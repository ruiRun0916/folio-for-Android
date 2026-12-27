#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ANDROID_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
RUST_DIR="$ANDROID_DIR/rust"

PROFILE="${1:-${FOLIO_RUST_PROFILE:-release}}"
case "$PROFILE" in
  release|debug) ;;
  *)
    echo "error: unsupported Rust profile '$PROFILE' (expected 'release' or 'debug')" >&2
    exit 1
    ;;
esac

ABIS_CSV="${FOLIO_ANDROID_ABIS:-arm64-v8a,armeabi-v7a,x86_64}"
MIN_SDK="${FOLIO_ANDROID_MIN_SDK:-26}"
OUT_DIR="${FOLIO_RUST_OUT_DIR:-$ANDROID_DIR/app/build/generated/rustJniLibs}"

if [[ ! -f "$RUST_DIR/Cargo.toml" ]]; then
  echo "error: Rust crate manifest not found at $RUST_DIR/Cargo.toml" >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: 'cargo' not found on PATH" >&2
  exit 1
fi

detect_ndk() {
  if [[ -n "${ANDROID_NDK_HOME:-}" && -d "${ANDROID_NDK_HOME}" ]]; then
    echo "$ANDROID_NDK_HOME"
    return 0
  fi
  if [[ -n "${ANDROID_NDK_ROOT:-}" && -d "${ANDROID_NDK_ROOT}" ]]; then
    echo "$ANDROID_NDK_ROOT"
    return 0
  fi

  local sdk_candidates=()
  [[ -n "${ANDROID_HOME:-}" ]] && sdk_candidates+=("$ANDROID_HOME")
  [[ -n "${ANDROID_SDK_ROOT:-}" ]] && sdk_candidates+=("$ANDROID_SDK_ROOT")

  if [[ -f "$ANDROID_DIR/local.properties" ]]; then
    local local_sdk
    local_sdk="$(grep -E '^sdk\.dir=' "$ANDROID_DIR/local.properties" | head -n 1 | cut -d= -f2- | sed 's/\\:/:/g; s/\\\\/\\/g' || true)"
    [[ -n "$local_sdk" ]] && sdk_candidates+=("$local_sdk")
  fi

  sdk_candidates+=("/opt/android-sdk" "$HOME/Android/Sdk" "$HOME/Library/Android/sdk")

  local sdk
  for sdk in "${sdk_candidates[@]}"; do
    if [[ -d "$sdk/ndk" ]]; then
      local highest
      highest="$(find "$sdk/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
      if [[ -n "$highest" && -d "$highest/toolchains/llvm/prebuilt" ]]; then
        echo "$highest"
        return 0
      fi
    fi
    if [[ -d "$sdk/ndk-bundle/toolchains/llvm/prebuilt" ]]; then
      echo "$sdk/ndk-bundle"
      return 0
    fi
  done

  return 1
}

NDK_DIR="$(detect_ndk || true)"
if [[ -z "$NDK_DIR" || ! -d "$NDK_DIR" ]]; then
  echo "error: Android NDK not found. Set ANDROID_NDK_HOME, ANDROID_NDK_ROOT, or install NDK under \$ANDROID_HOME/ndk/." >&2
  exit 1
fi

HOST_OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
HOST_ARCH="$(uname -m)"
PREBUILT_BASE="$NDK_DIR/toolchains/llvm/prebuilt"
TOOLCHAIN_DIR=""

case "$HOST_OS" in
  linux*)
    [[ -d "$PREBUILT_BASE/linux-x86_64" ]] && TOOLCHAIN_DIR="$PREBUILT_BASE/linux-x86_64"
    ;;
  darwin*)
    if [[ "$HOST_ARCH" == "arm64" && -d "$PREBUILT_BASE/darwin-arm64" ]]; then
      TOOLCHAIN_DIR="$PREBUILT_BASE/darwin-arm64"
    elif [[ -d "$PREBUILT_BASE/darwin-x86_64" ]]; then
      TOOLCHAIN_DIR="$PREBUILT_BASE/darwin-x86_64"
    fi
    ;;
esac

if [[ -z "$TOOLCHAIN_DIR" ]]; then
  TOOLCHAIN_DIR="$(find "$PREBUILT_BASE" -mindepth 1 -maxdepth 1 -type d | head -n 1 || true)"
fi

if [[ -z "$TOOLCHAIN_DIR" || ! -d "$TOOLCHAIN_DIR/bin" ]]; then
  echo "error: NDK LLVM toolchain not found under $PREBUILT_BASE" >&2
  exit 1
fi

echo "==> Folio Rust Android build"
echo "    NDK:      $NDK_DIR"
echo "    Profile:  $PROFILE"
echo "    ABIs:     $ABIS_CSV"
echo "    Min SDK:  $MIN_SDK"
echo "    Output:   $OUT_DIR"

LLVM_AR="$TOOLCHAIN_DIR/bin/llvm-ar"
LLVM_RANLIB="$TOOLCHAIN_DIR/bin/llvm-ranlib"
PAGE_ALIGN_FLAG="-C link-arg=-Wl,-z,max-page-size=16384"

IFS=',' read -r -a ABI_LIST <<< "$ABIS_CSV"
mkdir -p "$OUT_DIR"

for raw_abi in "${ABI_LIST[@]}"; do
  abi="$(echo "$raw_abi" | xargs)"
  [[ -z "$abi" ]] && continue

  case "$abi" in
    arm64-v8a)
      rust_target="aarch64-linux-android"
      clang_prefix="aarch64-linux-android${MIN_SDK}"
      cargo_env_suffix="AARCH64_LINUX_ANDROID"
      cc_env_suffix="aarch64_linux_android"
      ;;
    armeabi-v7a)
      rust_target="armv7-linux-androideabi"
      clang_prefix="armv7a-linux-androideabi${MIN_SDK}"
      cargo_env_suffix="ARMV7_LINUX_ANDROIDEABI"
      cc_env_suffix="armv7_linux_androideabi"
      ;;
    x86_64)
      rust_target="x86_64-linux-android"
      clang_prefix="x86_64-linux-android${MIN_SDK}"
      cargo_env_suffix="X86_64_LINUX_ANDROID"
      cc_env_suffix="x86_64_linux_android"
      ;;
    x86)
      rust_target="i686-linux-android"
      clang_prefix="i686-linux-android${MIN_SDK}"
      cargo_env_suffix="I686_LINUX_ANDROID"
      cc_env_suffix="i686_linux_android"
      ;;
    *)
      echo "error: unsupported Android ABI '$abi'" >&2
      exit 1
      ;;
  esac

  clang_bin="$TOOLCHAIN_DIR/bin/${clang_prefix}-clang"
  if [[ ! -x "$clang_bin" ]]; then
    echo "error: NDK linker not found or not executable: $clang_bin" >&2
    exit 1
  fi

  linker_var="CARGO_TARGET_${cargo_env_suffix}_LINKER"
  rustflags_var="CARGO_TARGET_${cargo_env_suffix}_RUSTFLAGS"
  cc_var="CC_${cc_env_suffix}"
  ar_var="AR_${cc_env_suffix}"
  ranlib_var="RANLIB_${cc_env_suffix}"

  existing_rustflags="${!rustflags_var:-}"
  combined_rustflags="${existing_rustflags:+$existing_rustflags }${PAGE_ALIGN_FLAG}"

  echo "==> Building libfolio_android.so for $abi ($rust_target)..."
  cargo_args=(
    build
    --manifest-path "$RUST_DIR/Cargo.toml"
    --target "$rust_target"
  )
  if [[ "$PROFILE" == "release" ]]; then
    cargo_args+=(--release)
  fi

  env \
    "$linker_var=$clang_bin" \
    "$rustflags_var=$combined_rustflags" \
    "$cc_var=$clang_bin" \
    "$ar_var=$LLVM_AR" \
    "$ranlib_var=$LLVM_RANLIB" \
    cargo "${cargo_args[@]}"

  built_so="$RUST_DIR/target/$rust_target/$PROFILE/libfolio_android.so"
  if [[ ! -f "$built_so" ]]; then
    echo "error: expected compiled library not found at $built_so" >&2
    exit 1
  fi

  mkdir -p "$OUT_DIR/$abi"
  cp -f "$built_so" "$OUT_DIR/$abi/libfolio_android.so"
  ls -lh "$OUT_DIR/$abi/libfolio_android.so"
done

echo "==> Done. Libraries staged in $OUT_DIR"
