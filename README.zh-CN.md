<div align="center">

# ss-resource-fetcher

《StellaSora》多区域资源抓取工具

[![CI Test](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/ci.yml)
[![Release](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/release.yml/badge.svg)](https://github.com/MakoStar/ss-resource-fetcher/actions/workflows/release.yml)
[![Latest Release](https://img.shields.io/github/v/release/MakoStar/ss-resource-fetcher?display_name=tag&sort=semver)](https://github.com/MakoStar/ss-resource-fetcher/releases/latest)

[English](README.md) | 简体中文

</div>

---

《StellaSora》多区域资源抓取工具，覆盖 `CN` / `EN` / `JP` / `KR` / `TW` 五个区域。

完整流水线：拉取清单 → AES-128-CBC 解密 → protobuf 解码 → 提取补丁清单 → 下载资源 → bsdiff 合并。

## 功能特性

- 三条独立链路：`client` 客户端资源、`launcher` 启动器包、`uncensor` 反和谐包
- 轻量清单版本探测：`probe` 只抓取远端清单与根清单，输出与 `ss_win.mani` 字段对齐的各区域状态 JSON，不下载资源也不合并
- 按波次 `tier` 下载与合并，完整还原补丁依赖链到最新版本
- 支持增量补丁与整文件 `_n` 补丁，合并前校验最终 hash，命中本地输出时自动增量合并
- 下载并发与合并多线程统一配置，默认下载并发 `16`，合并线程 `8`，全部任务生效
- 哈希校验与跨运行缓存，重复运行自动跳过已下载文件与已合并产物
- 平台感知：`GLOBAL.DEFAULT_PLATFORM` 切换 `win` / `and` / `ios`，产物按平台分目录
- 命令行可覆盖任意配置项，无需修改配置文件

## 环境与构建

需要 Rust 1.99.1+，使用 edition 2024。

```bash
git clone https://github.com/MakoStar/ss-resource-fetcher.git
cd ss-resource-fetcher
cargo build --release
```

构建产物位于 `target/release/ResourceFetcher`，Windows 下为 `ResourceFetcher.exe`，下文统一简写为 `ResourceFetcher`。

## 快速开始

```bash
ResourceFetcher client                 # 完整流水线：拉清单 → 下载 → 合并 → 版本 JSON
ResourceFetcher client -r              # 仅记录根清单与版本信息，不执行合并
ResourceFetcher probe                  # 轻量探测：远端清单 + 根清单 → 状态 JSON
ResourceFetcher probe -r CN,JP         # 仅探测指定区域
ResourceFetcher launcher -r CN -a      # 下载 CN 启动器全部资源
ResourceFetcher launcher -r CN -p '\.unity3d$' -k
ResourceFetcher uncensor -r CN         # 下载 CN 反和谐资源包
ResourceFetcher uncensor -d            # 从默认地址下载反和谐资源
```

自定义反和谐文件列表 `custom.json`：

```json
{
  "region": "CN",
  "files": ["win.unity3d"]
}
```

```bash
ResourceFetcher uncensor -c -p custom.json
```

## 子命令

| 子命令 | 说明 |
| --- | --- |
| `client` | 客户端资源流水线，下载并合并补丁后生成版本信息 |
| `probe` | 轻量清单版本探测，只输出各区域状态 JSON，不下载资源也不合并 |
| `launcher` | 下载启动器资源包，可指定区域与文件筛选范围 |
| `uncensor` | 下载反和谐资源包，支持区域、默认地址、自定义列表三种模式 |

常用参数：

| 子命令 | 参数 | 说明 |
| --- | --- | --- |
| `client` | `-r, --record` | 仅记录根清单与版本信息 |
| `client` | `-f, --filter_outdated [BOOL]` | 是否过滤过时补丁，默认 `true` |
| `probe` | `-r, --region <REGION>` | 指定探测区域，可重复或用逗号分隔，缺省时探测全部已配置区域 |
| `launcher` | `-r, --region <REGION>` | 指定区域，缺省时使用默认区域配置 |
| `launcher` | `-a, --all` | 下载清单中的全部文件 |
| `launcher` | `-p, --pattern <REGEX>` | 按正则筛选资源名，可重复传入 |
| `launcher` | `-f, --file <NAME>` | 按文件名或清单路径下载，可重复传入 |
| `launcher` | `-e, --regex [BOOL]` | 是否启用正则筛选 |
| `launcher` | `-k, --keep` | 按清单中的相对路径保存 |
| `uncensor` | `-r, --region <REGION>` | 从指定区域官方清单匹配下载 |
| `uncensor` | `-d, --default` | 从默认地址直接下载同名资源 |
| `uncensor` | `-c, --custom` | 使用自定义文件列表，需要搭配 `-p` |
| `uncensor` | `-p, --path <PATH>` | 自定义文件列表 JSON 路径 |
| `uncensor` | `-m, --manifest [BOOL]` | 是否保存资源与补丁清单 JSON，默认 `true` |

各子命令完整参数可通过 `ResourceFetcher <子命令> --help` 查看。

## 配置

默认使用内置默认值，不写入任何文件。配置支持临时覆盖与持久化两种方式。

### 临时覆盖

使用 `-s 段.键=值` 仅对本次运行生效，可重复传入；使用 `-d 键` 移除配置项。

```bash
ResourceFetcher client -s GLOBAL.DEFAULT_REGION=JP
ResourceFetcher client -s GLOBAL.DEFAULT_PLATFORM=and
ResourceFetcher client -s PATCH_UPDATE_TAG.PATCH_TAGS=[u,n]
ResourceFetcher client -s NETWORK.CONCURRENCY=24
ResourceFetcher client -s NETWORK.MERGE_THREADS=8
ResourceFetcher client -s NETWORK.ENABLE_CONCURRENCY=false
ResourceFetcher -d TASK.CLIENT.SERVERS.CN client
```

数组使用方括号，如 `-s 'TASK.CLIENT.REGISTRY.UNPACK_FILES=[data.arcx,lua.arcx]'`，重复传同一个键时追加。

### 持久化配置

```bash
ResourceFetcher --gen_config                    # 生成 ss-resource-fetcher.toml 并覆盖已有文件
ResourceFetcher --gen_config --add_comments=cn  # 生成带中文注释的配置文件
ResourceFetcher --print_keys                    # 列出全部配置键、类型与默认值
```

配置文件为 TOML，按以下分段组织：

| 分段 | 说明 |
| --- | --- |
| `GLOBAL` | 默认区域与默认平台 |
| `NETWORK` | 网络超时、重试、并发与合并线程 |
| `FILE_EXTENSION` | 清单扩展名 |
| `PATCH_UPDATE_TAG` | 补丁前缀、后缀与下载标签 |
| `TASK.CLIENT` | 客户端资源任务配置 |
| `TASK.LAUNCHER` | 启动器资源任务配置 |
| `TASK.UNCENSOR` | 反和谐资源任务配置 |

平台相关字段会按当前平台解析为真实值，切换 `GLOBAL.DEFAULT_PLATFORM` 后下次加载自动跟随。

### 并发与多线程

| 配置项 | 默认值 | 说明 |
| --- | --- | --- |
| `NETWORK.ENABLE_CONCURRENCY` | `true` | 是否开启下载并发与补丁合并多线程 |
| `NETWORK.CONCURRENCY` | `16` | 资源下载并发数 |
| `NETWORK.MERGE_THREADS` | `8` | 补丁合并线程数 |

- `client`、`launcher`、`uncensor` 全部任务均使用上述并发配置。
- 关闭 `NETWORK.ENABLE_CONCURRENCY` 后，所有任务下载并发与合并线程数强制降为 `1`。
- 脚本需要下载大量资源时，可根据网络与机器情况调整 `NETWORK.CONCURRENCY`，建议范围 `8` 到 `24`。

## 全局参数

| 参数 | 说明 |
| --- | --- |
| `-s, --set <KEY=VALUE>` | 覆盖配置项，可重复传入 |
| `-d, --del <KEY>` | 删除配置项，可重复传入 |
| `-g, --gen_config[=<BOOL>]` | 写入配置文件，未传值等价于 `true`，会覆盖已有文件 |
| `-a, --add_comments [<LANG>]` | 生成配置时附带注释，支持 `cn` / `en` |
| `--log_level <LEVEL>` | 日志级别，支持 `off` / `error` / `warn` / `info` / `debug` / `trace`，默认 `info` |
| `-p, --print_keys` | 打印全部配置键、类型与默认值 |
| `-h, --help` | 打印帮助 |
| `-V, --version` | 打印版本 |

## 输出目录

产物统一输出到 `output/`：

| 路径 | 内容 |
| --- | --- |
| `output/Manifest/<REGION>/` | 解码清单、补丁清单与可选原始清单 |
| `output/Manifest/<PLATFORM>_version.json` | 各区域版本信息 JSON |
| `output/Manifest/<PLATFORM>_manifest_state.json` | `probe` 输出的清单状态 JSON，字段对齐 `ss_win.mani`（`RES_VER`、`CLIENT_VER`、`CLIENT_VER_COMP_MODE`、`GAME_VER`、`CLEAR_EXPIRED_FILES`、`BIN_DIFF_PATCH_VER`、`BIN_DIFF_PATCH_INFO` 及关键 `FILES` 的 hash 与版本） |
| `output/Metadata/<REGION>/<PLATFORM>/` | 下载的补丁资源与清单缓存 |
| `output/Unpack/<REGION>/<PLATFORM>/` | 合并后的客户端资源产物 |
| `output/Uncensor/` | 反和谐清单、缓存、合并资源与默认地址下载产物 |
| `output/Launcher/<REGION>/` | 启动器资源与清单 |

已下载文件与已合并产物会校验 hash，命中缓存时日志标记 `cached:`；需要强制重新下载时可设置对应任务的 `OVERWRITE_RESOURCE` 开关，例如：

```bash
ResourceFetcher client -s TASK.CLIENT.FLAGS.OP.OVERWRITE_RESOURCE=true
ResourceFetcher launcher -s TASK.LAUNCHER.FLAGS.OP.OVERWRITE_RESOURCE=true
```

## 开发

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```