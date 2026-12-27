"""Select jobs for a push, pull request or manual CI run."""

import json
import os
import subprocess
from pathlib import Path


LANGUAGES = {'rust', 'python', 'go', 'js', 'csharp'}
SUITES = {'full', 'macos', 'sdk', 'distrib'}


def changed_files(base):
    # A pull_request checkout is the test merge. Its first parent is the
    # exact base used for the merge, even if the target branch has advanced.
    try:
        parent = subprocess.check_output(['git', 'rev-parse', 'HEAD^1']).decode().strip()
        if parent != base:
            return []
        diff = subprocess.check_output([
            'git', 'diff', '--name-only', '--no-renames', '-z', base, 'HEAD',
        ])
    except subprocess.CalledProcessError:
        return []
    # Treat a rename as a deletion and addition so both SDKs get tested.
    return [os.fsdecode(path) for path in diff.split(b'\0') if path]


def is_doc(path):
    return path == 'README.md' or (path.startswith('docs/') and path.endswith('.md'))


def select_paths(paths, jobs, checks, languages, suites):
    for path in paths:
        if is_doc(path):
            continue
        if path.startswith('test/'):
            continue
        if path in {'.cargo/config.toml', 'src/runtime/signal_stack.rs'}:
            suites.add('macos')
        if path.startswith(('guests/python/ports/ssl/host/', 'guests/python/ports/ssl/wit/')) \
                or path == 'src/runtime/tarantool_wasm/python_ssl.rs':
            checks.add('udeps')
            jobs.update({'release', 'ssl'})
        if path.startswith('guests/') and path.split('/')[1] in LANGUAGES:
            languages.add(path.split('/')[1])
        elif path.startswith(('wit/', 'guests/tests/')) or path in {'wkg.toml', 'wkg.lock'}:
            languages.update(LANGUAGES)
        elif path.startswith('src/'):
            checks.add('udeps')
            if path.endswith(('/interpreter.rs', '/python_ssl.rs')):
                languages.add('python')
            elif path.startswith(('src/bindings/', 'src/lua/')) or path in {
                'src/ffi.rs', 'src/lib.rs', 'src/runtime/convert.rs',
                'src/runtime/tarantool_wasm.rs', 'src/runtime/tarantool_wasm/linker.rs',
                'src/runtime/tarantool_wasm/store.rs',
            }:
                languages.update(LANGUAGES)
        else:
            # Includes Cargo manifests, CI, packaging and unknown paths.
            suites.add('full')


def plan(event, ref, paths=()):
    jobs, checks, languages, suites = set(), set(), set(), set()
    if 'pull_request' in event:
        if event['action'] == 'labeled':
            # The ordinary run for this SHA already owns the base checks.
            suites = {s for s in SUITES if event['label']['name'].lower() == s + '-ci'}
            base = False
        else:
            labels = {label['name'].lower() for label in event['pull_request']['labels']}
            suites = {s for s in SUITES if s + '-ci' in labels}
            base = not paths or not all(map(is_doc, paths))
            if not paths:
                suites.add('full')
            select_paths(paths, jobs, checks, languages, suites)
    elif 'inputs' in event:
        suite = event['inputs']['suite']
        if suite not in SUITES:
            raise ValueError(f'Unknown suite {suite}')
        suites.add(suite)
        base = suite == 'full'
    else:
        base = True
        suites.add('full')
        if ref.startswith('refs/tags/v'):
            suites.add('macos')

    if base:
        jobs.update({'build', 'debug'})
        checks.add('rust')
    if 'full' in suites:
        suites.update({'sdk', 'distrib'})
        jobs.add('package')
        checks.update({'actionlint', 'udeps'})
    if 'macos' in suites:
        jobs.add('macos')
    if 'distrib' in suites:
        jobs.update({'release', 'distrib'})
    if jobs & {'debug', 'distrib', 'macos'}:
        jobs.add('fixtures')
    if 'sdk' in suites:
        jobs.update({'release', 'ssl'})
        languages.update(LANGUAGES)
    if languages:
        jobs.update({'sdk', 'integration'})
    if checks:
        jobs.add('lint')
    return {'jobs': sorted(jobs), 'checks': sorted(checks), 'languages': sorted(languages)}


if __name__ == '__main__':
    payload = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text())
    files = []
    if 'pull_request' in payload and payload['action'] != 'labeled':
        files = changed_files(payload['pull_request']['base']['sha'])
    result = plan(payload, os.environ['GITHUB_REF'], files)
    print(json.dumps(result, indent=2))
    with open(os.environ['GITHUB_OUTPUT'], 'a') as output:
        for key, values in result.items():
            print(f'{key}={json.dumps(values)}', file=output)
