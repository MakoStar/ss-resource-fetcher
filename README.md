<div align="center">

# ss-resource-fetcher

A multi-region resource fetcher for StellaSora

[![CI Test](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/ci.yml)
[![Release](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/release.yml/badge.svg)](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/release.yml)
[![Latest Release](https://img.shields.io/github/v/release/MakoStar/ss-resource-fetcher?display_name=tag&sort=semver)](https://github.com/MakoStar/ss-resource-fetcher/releases/latest)

English | [简体中文](README.zh-CN.md)

</div>

---

A multi-region resource fetcher for StellaSora, covering `CN` / `EN` / `JP` / `KR` / `TW`.

Full pipeline: fetch manifest → AES-128-CBC decrypt → protobuf decode → extract patch manifest → download resources → bsdiff merge.

## Features

- Three independent pipelines: `client` resources, `launcher` pack, and `uncensor` pack
- Lightweight manifest version probe: `probe` fetches only the remote manifest and root manifest, then writes per-region state JSON aligned with `ss_win.mani` fields without downloading resources or merging
- Tiered download and merge restoring the full patch dependency chain to the latest version
- Supports incremental patches and whole-file `_n` patches, verifies the final hash before merging, and performs incremental merges when local output matches a previous base
- Unified download concurrency and merge threading, with defaults of `16` downloads and `8` merge threads applied to every task
- Hash verification and cross-run cache, automatically skipping downloaded files and merged artifacts on repeated runs
- Platform aware: `GLOBAL.DEFAULT_PLATFORM` switches between `win` / `and` / `ios`, with outputs separated by platform
- Any config item can be overridden from the command line without editing config files

## Requirements and Build

Requires Rust 1.99.1+ with edition 2024.

```bash
git clone https://github.com/MakoStar/ss-resource-fetcher.git
cd ss-resource-fetcher
cargo build --release
```

The binary is located at `target/release/ResourceFetcher`, or `ResourceFetcher.exe` on Windows, referred to as `ResourceFetcher` below.

## Quick Start

```bash
ResourceFetcher client                 # full pipeline: manifest → download → merge → version JSON
ResourceFetcher client -r              # record root manifest and version info only, no merge
ResourceFetcher probe                  # lightweight probe: manifest + root manifest → state JSON
ResourceFetcher probe -r CN,JP         # probe selected regions only
ResourceFetcher launcher -r CN -a      # download all CN launcher resources
ResourceFetcher launcher -r CN -p '\.unity3d$' -k
ResourceFetcher uncensor -r CN         # download the CN uncensor pack
ResourceFetcher uncensor -d            # download uncensor resources from the default URL
```

Custom uncensor file list `custom.json`:

```json
{
  "region": "CN",
  "files": ["win.unity3d"]
}
```

```bash
ResourceFetcher uncensor -c -p custom.json
```

## Subcommands

| Subcommand | Description |
| --- | --- |
| `client` | Client resource pipeline that downloads and merges patches and generates version info |
| `probe` | Lightweight manifest version probe that writes per-region state JSON without downloading resources or merging |
| `launcher` | Download launcher packs with region and file scope selection |
| `uncensor` | Download uncensor packs in region, default URL, or custom list mode |

Common options:

| Subcommand | Option | Description |
| --- | --- | --- |
| `client` | `-r, --record` | Record root manifest and version info only |
| `client` | `-f, --filter_outdated [BOOL]` | Whether to filter outdated patches, defaults to `true` |
| `probe` | `-r, --region <REGION>` | Region to probe, repeatable or comma separated, all configured regions if unset |
| `launcher` | `-r, --region <REGION>` | Target region, defaults to the configured default region |
| `launcher` | `-a, --all` | Download every file in the manifest |
| `launcher` | `-p, --pattern <REGEX>` | Filter resource names by regex, repeatable |
| `launcher` | `-f, --file <NAME>` | Download by file name or manifest path, repeatable |
| `launcher` | `-e, --regex [BOOL]` | Whether to enable regex matching |
| `launcher` | `-k, --keep` | Keep relative manifest paths when saving |
| `uncensor` | `-r, --region <REGION>` | Match and download from the specified region manifest |
| `uncensor` | `-d, --default` | Download same-named resources directly from the default URL |
| `uncensor` | `-c, --custom` | Use a custom file list, requires `-p` |
| `uncensor` | `-p, --path <PATH>` | Path to the custom file list JSON |
| `uncensor` | `-m, --manifest [BOOL]` | Whether to save resource and patch manifest JSON, defaults to `true` |

Run `ResourceFetcher <subcommand> --help` for all options of each subcommand.

## Configuration

Built-in defaults are used and no files are written by default. Configuration supports temporary overrides and persistent files.

### Temporary Overrides

Use `-s SECTION.KEY=VALUE` for the current run only, repeatable. Use `-d KEY` to remove a config item.

```bash
ResourceFetcher client -s GLOBAL.DEFAULT_REGION=JP
ResourceFetcher client -s GLOBAL.DEFAULT_PLATFORM=and
ResourceFetcher client -s PATCH_UPDATE_TAG.PATCH_TAGS=[u,n]
ResourceFetcher client -s NETWORK.CONCURRENCY=24
ResourceFetcher client -s NETWORK.MERGE_THREADS=8
ResourceFetcher client -s NETWORK.ENABLE_CONCURRENCY=false
ResourceFetcher -d TASK.CLIENT.SERVERS.CN client
```

Arrays use brackets, for example `-s 'TASK.CLIENT.REGISTRY.UNPACK_FILES=[data.arcx,lua.arcx]'`. Repeating the same key appends values.

### Persistent Config

```bash
ResourceFetcher --gen_config                    # generate ss-resource-fetcher.toml, overwrites existing file
ResourceFetcher --gen_config --add_comments=cn  # generate config with Chinese comments
ResourceFetcher --print_keys                    # list all config keys, types, and defaults
```

The config file is TOML and organized into the following sections:

| Section | Description |
| --- | --- |
| `GLOBAL` | Default region and default platform |
| `NETWORK` | Network timeouts, retries, download concurrency, and merge threads |
| `FILE_EXTENSION` | Manifest file extensions |
| `PATCH_UPDATE_TAG` | Patch prefixes, suffixes, and download tags |
| `TASK.CLIENT` | Client resource task configuration |
| `TASK.LAUNCHER` | Launcher resource task configuration |
| `TASK.UNCENSOR` | Uncensor resource task configuration |

Platform-related fields are resolved to real values for the current platform and automatically follow changes to `GLOBAL.DEFAULT_PLATFORM` on the next load.

### Concurrency and Multithreading

| Config Key | Default | Description |
| --- | --- | --- |
| `NETWORK.ENABLE_CONCURRENCY` | `true` | Enable download concurrency and patch merge multithreading |
| `NETWORK.CONCURRENCY` | `16` | Resource download concurrency |
| `NETWORK.MERGE_THREADS` | `8` | Patch merge thread count |

- All `client`, `launcher`, and `uncensor` tasks use the concurrency settings above.
- Disabling `NETWORK.ENABLE_CONCURRENCY` forces download concurrency and merge threads to `1` for every task.
- For scripts downloading many resources, tune `NETWORK.CONCURRENCY` based on network and machine limits, with a recommended range of `8` to `24`.

## Global Options

| Option | Description |
| --- | --- |
| `-s, --set <KEY=VALUE>` | Override a config item, repeatable |
| `-d, --del <KEY>` | Remove a config item, repeatable |
| `-g, --gen_config[=<BOOL>]` | Write config file, omitted value means `true`, overwrites existing file |
| `-a, --add_comments [<LANG>]` | Add comments when generating config, supports `cn` / `en` |
| `--log_level <LEVEL>` | Log level: `off` / `error` / `warn` / `info` / `debug` / `trace`, defaults to `info` |
| `-p, --print_keys` | Print all config keys, types, and defaults |
| `-h, --help` | Print help |
| `-V, --version` | Print version |

## Output

All outputs are written under `output/`:

| Path | Contents |
| --- | --- |
| `output/Manifest/<REGION>/` | Decoded manifests, patch manifests, and optional raw manifests |
| `output/Manifest/<PLATFORM>_version.json` | Version info JSON for each region |
| `output/Manifest/<PLATFORM>_manifest_state.json` | Manifest state JSON written by `probe`, fields aligned with `ss_win.mani` (`RES_VER`, `CLIENT_VER`, `CLIENT_VER_COMP_MODE`, `GAME_VER`, `CLEAR_EXPIRED_FILES`, `BIN_DIFF_PATCH_VER`, `BIN_DIFF_PATCH_INFO`, and key `FILES` hash/version) |
| `output/Metadata/<REGION>/<PLATFORM>/` | Downloaded patch resources and manifest cache |
| `output/Unpack/<REGION>/<PLATFORM>/` | Merged client resource artifacts |
| `output/Uncensor/` | Uncensor manifests, cache, merged resources, and default URL downloads |
| `output/Launcher/<REGION>/` | Launcher resources and manifests |

Downloaded files and merged artifacts are hash-verified, and cache hits are logged as `cached:`. To force re-downloading, enable the `OVERWRITE_RESOURCE` flag for the corresponding task, for example:

```bash
ResourceFetcher client -s TASK.CLIENT.FLAGS.OP.OVERWRITE_RESOURCE=true
ResourceFetcher launcher -s TASK.LAUNCHER.FLAGS.OP.OVERWRITE_RESOURCE=true
```

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```
