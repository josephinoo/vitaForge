# vitaforge_icon.suprx: the notification-icon module (C++, PAF). Needs network on first build
# to fetch the pinned PAF headers (GPL-3 ScePaf-RE + vitasdk-paf-component).
set -e
cd "$(dirname "$0")"
OUT=../../target/plugin/icon
PAF=../../target/plugin/paf
mkdir -p "$OUT"
if [ ! -f "$PAF/inc/paf.h" ]; then
  rm -rf "$PAF" && mkdir -p "$PAF"
  git clone -q https://github.com/GrapheneCt/ScePaf-RE "$PAF/ScePaf-RE"
  git -C "$PAF/ScePaf-RE" checkout -q b76d6ae00516b107d37e7e8a1a16211e3b729a07
  git clone -q https://github.com/Princess-of-Sleeping/vitasdk-paf-component "$PAF/comp"
  git -C "$PAF/comp" checkout -q 9a68b07aa2d7247a756765bf154f292cda20aed3
  (cd "$PAF/ScePaf-RE" && patch -p2 -s < ../comp/vitasdk_2.patch)
  mkdir -p "$PAF/inc" && cp -r "$PAF/ScePaf-RE/include/." "$PAF/inc/"
  cp "$PAF/comp/include/map" "$PAF/inc/paf/std/map"
  cp "$PAF/comp/include/math.h" "$PAF/inc/paf/math/math.h"
fi
arm-vita-eabi-g++ -c -O2 -fno-rtti -fno-exceptions -fno-builtin -fshort-wchar -fno-threadsafe-statics \
  -fno-sized-deallocation -ffunction-sections -fdata-sections -Wno-unused-function -Wno-sign-compare \
  -Wno-template-body '-D__declspec(x)=' -I"$PAF/inc" notify_icon.cpp -o "$OUT/notify_icon.o"
python3 -I gen_paf_stubs.py "$PAF/ScePaf-RE/lib" "$OUT/notify_icon.o" > "$OUT/paf_stubs.S"
arm-vita-eabi-gcc -Wl,-q -Wl,--gc-sections -Wl,--undefined=module_start -Wl,--undefined=module_stop -Wl,--undefined=vfi_set -nostdlib -nostartfiles -o "$OUT/icon.elf" \
  "$OUT/notify_icon.o" "$OUT/paf_stubs.S" \
  -lSceLibKernel_stub -lSceIofilemgr_stub -lSceKernelThreadMgr_stub -ltaihen_stub -lgcc
# no C runtime runs static constructors: refuse a build that has any
if arm-vita-eabi-objdump -h "$OUT/icon.elf" | grep -q -E '\.init_array|\.ctors'; then
  echo "static constructors in vitaforge_icon: not allowed" >&2; exit 1
fi
arm-vita-eabi-strip -g "$OUT/icon.elf"
vita-elf-create -e exports.yml "$OUT/icon.elf" "$OUT/icon.velf"
vita-make-fself -c -a 0x2800000000000001 "$OUT/icon.velf" "$OUT/vitaforge_icon.suprx"
ls -l "$OUT/vitaforge_icon.suprx"
