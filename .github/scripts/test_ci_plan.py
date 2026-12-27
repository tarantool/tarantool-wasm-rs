import subprocess
import unittest
from unittest.mock import patch

from ci_plan import LANGUAGES, changed_files, plan


def pr(*paths, labels=(), added=None):
    event = {
        'action': 'labeled' if added else 'synchronize',
        'pull_request': {'labels': [{'name': label} for label in labels]},
        'label': {'name': added},
    }
    return plan(event, 'refs/pull/1/merge', paths)


class PlanTest(unittest.TestCase):
    def test_base(self):
        self.assertEqual(pr('README.md', 'docs/guide.md')['jobs'], [])
        self.assertEqual(pr('test/lualib/bind_test.lua'), {
            'jobs': ['build', 'debug', 'fixtures', 'lint'], 'checks': ['rust'], 'languages': [],
        })
        self.assertEqual(pr('test/fixtures/build.py'), pr('test/lualib/bind_test.lua'))
        self.assertEqual(pr('src/runtime/tx.rs')['checks'], ['rust', 'udeps'])
        self.assertIn('macos', pr('src/runtime/signal_stack.rs')['jobs'])

    def test_sdk_selection(self):
        for lang in LANGUAGES:
            with self.subTest(lang=lang):
                result = pr(f'guests/{lang}/README.md')
                self.assertEqual(result['languages'], [lang])
                self.assertEqual(result['checks'], ['rust'])
                self.assertIn('sdk', result['jobs'])
                self.assertIn('integration', result['jobs'])
                self.assertNotIn('release', result['jobs'])
        self.assertEqual(pr('guests/rust/Cargo.lock')['languages'], ['rust'])

    def test_shared_contract(self):
        for path in ('wit/adder.wit', 'wkg.lock', 'src/bindings/tuple.rs',
                     'src/runtime/tarantool_wasm/linker.rs', 'guests/tests/compatibility_test.lua'):
            self.assertEqual(pr(path)['languages'], sorted(LANGUAGES))

    def test_native_ssl(self):
        result = pr('guests/python/ports/ssl/host/src/lib.rs')
        self.assertEqual(result, pr('guests/python/ports/ssl/wit/host.wit'))
        self.assertEqual(result, pr('src/runtime/tarantool_wasm/python_ssl.rs'))
        self.assertEqual(result['languages'], ['python'])
        self.assertEqual(result['checks'], ['rust', 'udeps'])
        self.assertTrue({'build', 'release', 'ssl'} <= set(result['jobs']))

    def test_extra_runs_are_independent(self):
        self.assertEqual(pr(added='macos-ci', labels=['full-ci'])['jobs'], ['fixtures', 'macos'])
        self.assertEqual(pr(added='distrib-ci')['jobs'], ['distrib', 'fixtures', 'release'])
        self.assertEqual(pr(added='other')['jobs'], [])
        self.assertEqual(pr(added='sdk-ci')['jobs'], ['integration', 'release', 'sdk', 'ssl'])
        self.assertEqual(pr(added='Full-CI'), pr(added='full-ci'))
        for label in ('full-ci', 'sdk-ci'):
            result = pr(added=label)
            self.assertNotIn('debug', result['jobs'])
            self.assertEqual(result['languages'], sorted(LANGUAGES))

    def test_combined_labels_on_next_commit(self):
        result = pr('test/a.lua', labels=['SDK-CI', 'distrib-ci', 'macos-ci'])
        self.assertEqual(result['jobs'], [
            'build', 'debug', 'distrib', 'fixtures', 'integration', 'lint',
            'macos', 'release', 'sdk', 'ssl',
        ])
        self.assertEqual(pr('README.md', labels=['macos-ci'])['jobs'], ['fixtures', 'macos'])

    def test_full_and_tag(self):
        full = plan({}, 'refs/heads/master')
        self.assertEqual(full['jobs'], [
            'build', 'debug', 'distrib', 'fixtures', 'integration', 'lint',
            'package', 'release', 'sdk', 'ssl',
        ])
        for paths in ((), ('unknown',), ('Cargo.lock',), ('.github/workflows/ci.yml',)):
            self.assertEqual(pr(*paths), full)
        self.assertEqual(plan({'inputs': {'suite': 'full'}}, 'refs/tags/v1'), full)
        self.assertEqual(plan({'inputs': {'suite': 'macos'}}, 'refs/heads/master')['jobs'],
                         ['fixtures', 'macos'])
        tag = plan({}, 'refs/tags/v1')
        self.assertEqual(set(tag['jobs']), set(full['jobs']) | {'macos'})

    @patch('ci_plan.subprocess.check_output')
    def test_renames_and_unavailable_base(self, git):
        git.side_effect = [b'base\n', b'guests/js/a b\0guests/go/a b\0', b'new-base\n']
        self.assertEqual(pr(*changed_files('base'))['languages'], ['go', 'js'])
        self.assertIn('--no-renames', git.call_args.args[0])
        self.assertIn('package', pr(*changed_files('base'))['jobs'])

    @patch('ci_plan.subprocess.check_output')
    def test_failed_or_empty_diff(self, git):
        git.side_effect = [subprocess.CalledProcessError(1, 'git'), b'base', b'']
        for _ in range(2):
            self.assertIn('package', pr(*changed_files('base'))['jobs'])


if __name__ == '__main__':
    unittest.main()
