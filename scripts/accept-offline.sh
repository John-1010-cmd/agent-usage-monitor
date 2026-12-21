#!/bin/sh
# Keep caller settings, credentials and client paths out of the acceptance shell.
/usr/bin/env -i PATH="$PATH" LANG=en_US.UTF-8 /bin/bash --noprofile --norc -s -- "$@" <<'AUM_OFFLINE'
set -euo pipefail
umask 077

usage() {
  printf '%s\n' \
    '在仓库根目录运行 sh scripts/accept-offline.sh (--core | --macos) [--install-offline]' \
    '  --core             前端、合成夹具、Rust 和终端烟测' \
    '  --macos            包含核心检查，另构建一次调试应用并串行验收原生窗口' \
    '  --install-offline  先用项目私有缓存和冻结的锁文件安装依赖' \
    '默认只显示帮助。仅接受以上选项，不接受日志、路径或转发参数。'
}

if [[ $# == 0 || ( $# == 1 && ( $1 == -h || $1 == --help ) ) ]]; then
  usage
  exit 0
fi
mode=
install=0
for option in "$@"; do
  case "$option" in
    --core|--macos) [[ -z $mode ]] || { usage >&2; exit 2; }; mode=$option ;;
    --install-offline) [[ $install == 0 ]] || { usage >&2; exit 2; }; install=1 ;;
    *) usage >&2; exit 2 ;;
  esac
done
[[ -n $mode ]] || { usage >&2; exit 2; }

stop() { printf '停止验收，%s\n' "$1" >&2; exit 1; }
[[ -f scripts/accept-offline.sh && -f src-tauri/Cargo.toml && -f pnpm-lock.yaml ]] ||
  stop '请从仓库根目录启动。'
for directory in .work .work/bin .work/native .work/native/{tool-home,rustup,cargo}; do
  [[ -d $directory && ! -L $directory ]] || stop '缺少项目私有工具目录，或目录为链接。'
done
export HOME="$PWD/.work/native/tool-home" CFFIXED_USER_HOME="$PWD/.work/native/tool-home"
export RUSTUP_HOME="$PWD/.work/native/rustup" CARGO_HOME="$PWD/.work/native/cargo"
export PATH="$PWD/.work/bin:$CARGO_HOME/bin:$PATH"
export CARGO_NET_OFFLINE=true CARGO_NET_RETRY=0 RUSTUP_AUTO_INSTALL=0
export COREPACK_ENABLE_NETWORK=0 npm_config_offline=true npm_config_fetch_retries=0
export GIT_OPTIONAL_LOCKS=0

record_counts() {
  local changes entries
  changes=$(git -c core.fsmonitor=false status --porcelain=v1 -uall | wc -l) || return 1
  entries=$(python3 -I -B -c 'import os; print(len(os.listdir(".work")))') || return 1
  printf '[%s] Git 状态条目 %d，.work 顶层条目 %d\n' "$phase" "$changes" "$entries"
}

phase=预检
on_exit() {
  local status=$?
  if [[ $status != 0 ]]; then
    printf '[%s] 验收中止，退出码 %d。\n' "$phase" "$status" >&2
    record_counts >&2 || printf '无法取得完整计数。\n' >&2
  fi
}
trap on_exit EXIT

stage() {
  phase=$1
  shift
  printf '\n>>> %s\n' "$phase"
  "$@" </dev/null
  record_counts
}

preflight() {
  local tool
  for tool in git python3 node shasum; do
    command -v "$tool" >/dev/null || stop "缺少 $tool。"
  done
  [[ $mode != --macos || ( $OSTYPE == darwin* && -x /usr/bin/sandbox-exec ) ]] ||
    stop '窗口验收需要 macOS 和 sandbox-exec。'
  [[ $(command -v cargo) == "$CARGO_HOME/bin/cargo" && $(command -v pnpm) == "$PWD/.work/bin/pnpm" ]] ||
    stop '未找到项目私有 cargo 或 pnpm。'
  python3 -I -B -c '
from pathlib import Path
import sys
root = Path(".work").resolve(strict=True)
for name in ("bin/pnpm", "native/cargo/bin/cargo", "native/cargo/bin/rustup"):
    if root not in (root / name).resolve(strict=True).parents:
        sys.exit("工具链接超出项目私有目录。")
'
  [[ $(node --version) == "v$(<.node-version)" && $(pnpm --version) == 10.32.1 ]] ||
    stop '需要项目指定的 Node 和 pnpm 版本。'
  for tool in cargo rustc cargo-fmt rustfmt cargo-clippy clippy-driver; do
    [[ $(command -v "$tool") == "$CARGO_HOME/bin/$tool" ]] &&
      "$CARGO_HOME/bin/rustup" which "$tool" >/dev/null ||
      stop "本机私有 Rust 工具链缺少 $tool。"
  done
  if [[ $install == 1 ]]; then
    [[ -d .work/m0-js/store && ! -L .work/m0-js && ! -L .work/m0-js/store ]] ||
      stop '缺少项目私有 pnpm 缓存目录。'
  fi
}

dependencies() {
  local tool
  for tool in tsc vite tauri; do
    [[ -x node_modules/.bin/$tool ]] || stop "缺少本地 $tool，可在缓存齐备时指定 --install-offline。"
  done
}

stage 工具预检 preflight
if [[ $install == 1 ]]; then
  stage 离线安装 pnpm install --frozen-lockfile --offline --store-dir "$PWD/.work/m0-js/store"
fi
stage 项目依赖 dependencies
# For --macos the existing Tauri beforeBuildCommand runs pnpm run build once.
if [[ $mode == --core ]]; then
  stage 前端构建 pnpm run build
else
  stage 前端及原生调试构建 pnpm exec tauri build --debug --no-bundle -- --locked
fi
stage 合成夹具 pnpm run check:fixtures
stage Node测试 node --test --test-reporter=tap scripts/tests/*.test.mjs
stage 账本哈希 shasum -a 256 -c src-tauri/tests/fixtures/ledger/SHA256SUMS
manifest=src-tauri/Cargo.toml
stage Rust格式 cargo fmt --manifest-path "$manifest" --check
stage Clippy cargo clippy --manifest-path "$manifest" --locked --offline --all-targets -- -D warnings
stage Rust测试 cargo test --manifest-path "$manifest" --locked --offline
stage 匿名计量统计 cargo test --manifest-path "$manifest" --locked --offline --example usage_snapshot --example readonly_stats
stage 构建示例 cargo build --manifest-path "$manifest" --locked --offline \
  --example seed_dashboard_smoke --example import_demo --example observe_meters \
  --example observe_follow --example observe_set --example observe_antigravity --example usage_snapshot \
  --example readonly_stats
stage 合成导入 python3 -B scripts/smoke-import.py
stage 合成跟读 python3 -B scripts/smoke-follow.py
stage 多文件核对 python3 -B scripts/smoke-set.py
stage Antigravity静态核对 python3 -B scripts/smoke-antigravity.py
if [[ $mode == --macos ]]; then
  stage 候选包校验用例 python3 -B scripts/tests/test_package_macos.py
  stage 主窗口 pnpm run smoke:macos
  stage 采集看板 python3 -B scripts/smoke-alpha.py
  stage 本机统计 env AUM_KEEP_ALPHA_PROOF=1 python3 -B scripts/smoke-local-stats.py
  stage 生命周期 python3 -B scripts/smoke-lifecycle.py
fi
printf '\n已完成离线验收 %s。\n' "$mode"
AUM_OFFLINE
