# Installing the native module

The release libraries support Linux x86-64 with glibc 2.28 or later and
macOS arm64. Tests cover Tarantool 3.6 and later. The library does not
require an exact Tarantool patch version.

## Install a release

Download the library from the [GitHub release](https://github.com/tarantool/tarantool-wasm-rs/releases/latest)
and save it in your application directory under the name below. Run the
check from that directory. It exits silently if Lua can load the module.

| Platform | Release file | Save as |
| --- | --- | --- |
| Linux x86-64 | `tarantool-wasm-<version>-linux-x86_64.so` | `wasm.so` |
| macOS arm64 | `tarantool-wasm-<version>-macos-arm64.dylib` | `wasm.dylib` |

```sh
LUA_CPATH='./?.so;./?.dylib;;' tarantool -e "assert(require('wasm').load)"
```

Use the same `LUA_CPATH` when running your script. The trailing `;;` keeps
Lua's default search paths. To use features listed as unreleased in the
[changelog](../CHANGELOG.md), [build from source](developer_guide.md#build-from-source).

## Supported matrix

| Distribution | Test environment |
| --- | --- |
| Ubuntu 22.04 | `tarantool/testing:ubuntu-jammy` |
| Debian 12 | `packpack/packpack:debian-bookworm` |
| Fedora 39 | `packpack/packpack:fedora-39` |
| CentOS 8 | `packpack/packpack:centos-8` |
| RED OS 7.3.4 | `packpack/packpack:redos-7.3` |
| Astra Linux 1.7 | `packpack/packpack:astra-1.7` |

The Linux release library is built on CentOS 8 and tested unchanged in each
environment above. Tests include Python startup and non-SSL calls with
unavailable or incompatible OpenSSL, plus SSL calls with OpenSSL 3 installed.

## Binary compatibility

A current Ubuntu, Debian, or Fedora build can require newer GLIBC symbols than
older supported systems provide. The portable Linux library is built in EL8
and requires no GLIBC symbols newer than 2.28. OpenSSL is loaded dynamically
when Python SSL calls need it.
