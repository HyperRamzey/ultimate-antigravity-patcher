#!/usr/bin/env bash
# Сборка релиза с оптимизацией как в makepkg для Rust, но без target-cpu=native.
#
# /etc/makepkg.conf.d/rust.conf задаёт:
#   RUSTFLAGS="-C opt-level=3 -C target-cpu=native -C linker=clang \
#              -C link-arg=-fuse-ld=mold -C link-arg=-Wl,-z,pack-relative-relocs"
#   CARGO_PROFILE_RELEASE_LTO=thin, CODEGEN_UNITS=1
# Здесь повторяется то же самое, кроме двух вещей:
#   * вместо native собираются уровни x86-64-v2 и x86-64-v3, чтобы бинарник
#     работал на любом процессоре не старше уровня, а не на машине сборщика;
#   * clang+mold и RELR подключаются только если они действительно есть,
#     иначе сборка ломается там, где их нет (CI, другие машины).
#
# Оптимизационная форма (opt-level=3, thin LTO, codegen-units=1) лежит в
# [profile.release] в Cargo.toml; сюда попадают только флаги процессора и линковки.
#
# Использование:
#   scripts/release-microarch.sh                      # v2 и v3 для x86_64-linux
#   scripts/release-microarch.sh x86_64-pc-windows-gnu
#   MICROARCH="v3" scripts/release-microarch.sh       # один уровень
set -euo pipefail

TRIPLE="${1:-x86_64-unknown-linux-gnu}"
LEVELS=${MICROARCH:-"v2 v3"}
DIST=${DIST:-dist}
BIN=ultimate-antigravity-patcher
EXT=$([[ $TRIPLE == *windows* ]] && echo ".exe" || echo "")

# Уровень x86-64 соответствует этим наборам инструкций; на других архитектурах
# флаг target-cpu просто не применяется.
case $TRIPLE in
  x86_64*) IS_X86=1 ;;
  *) IS_X86=0 ;;
esac

LINK_FLAGS=()
if command -v clang >/dev/null 2>&1 && command -v ld.mold >/dev/null 2>&1; then
  LINK_FLAGS+=(-C linker=clang -C link-arg=-fuse-ld=mold)
fi
if [[ $IS_X86 == 1 ]]; then
  # RELR уменьшает перемещения в бинарнике; проверяем, что линкер их принимает.
  if cc -Wl,-z,pack-relative-relocs -x c /dev/null -o /dev/null >/dev/null 2>&1; then
    LINK_FLAGS+=(-C link-arg=-Wl,-z,pack-relative-relocs)
  fi
fi

for level in $LEVELS; do
  case $level in
    v2) CPU=x86-64-v2 ;;
    v3) CPU=x86-64-v3 ;;
    *) echo "неизвестный уровень: $level (бывает v2 или v3)" >&2; exit 2 ;;
  esac

  RUSTFLAGS=()
  if [[ $IS_X86 == 1 ]]; then
    RUSTFLAGS+=(-C "target-cpu=$CPU")
  fi
  if ((${#LINK_FLAGS[@]})); then
    RUSTFLAGS+=("${LINK_FLAGS[@]}")
  fi

  echo "==> $TRIPLE  target-cpu=${IS_X86:+$CPU}${IS_X86:+ }  RUSTFLAGS=${RUSTFLAGS[*]:-<none>}"
  # RUSTFLAGS меняются между уровнями, поэтому кэш перезапускается сам: набор
  # объектов от другой микроархитектуры не должен попасть в выходной файл.
  env RUSTFLAGS="${RUSTFLAGS[*]:-}" cargo build --release --locked --target "$TRIPLE"

  src="target/$TRIPLE/release/$BIN$EXT"
  out_dir="$DIST/$TRIPLE/$CPU"
  out="$out_dir/$BIN-${level#v}$EXT"
  mkdir -p "$out_dir"
  cp -f "$src" "$out"
  strip --strip-all "$out" 2>/dev/null || true
  (cd "$out_dir" && sha256sum "$(basename "$out")" > "$(basename "$out").sha256")
  echo "    -> $out  ($(stat -c %s "$out" 2>/dev/null || stat -f %z "$out") байт)"
done

echo
echo "Готово. Архивы: $DIST/$TRIPLE/<target-cpu>/"
