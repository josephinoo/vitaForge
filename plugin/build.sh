#!/bin/sh
# Builds plugin/vitaforge_bg.suprx. Needs the vitasdk bin dir on PATH.
set -e
cd "$(dirname "$0")"
OUT=../target/plugin
BSSL_OUT=$OUT/bearssl
mkdir -p "$OUT" "$BSSL_OUT"

# Build BearSSL 0.6 static archive once (cached in target/plugin/bearssl/libbearssl.a)
if [ ! -f "$BSSL_OUT/libbearssl.a" ]; then
  for f in $(find third_party/bearssl/src -name '*.c' | sort); do
    obj="$BSSL_OUT/$(echo "$f" | tr '/.' '__').o"
    arm-vita-eabi-gcc -O3 -w -fno-builtin -ffunction-sections -fdata-sections \
      -DBR_64=0 -DBR_LE_UNALIGNED=1 -DBR_USE_UNIX_TIME=0 -DBR_USE_GETENTROPY=0 \
      -DBR_USE_URANDOM=0 -DBR_USE_WIN32_RAND=0 -DBR_USE_WIN32_TIME=0 -DBR_NO_ARITH_SHIFT=0 \
      -Ithird_party/bearssl/inc -Ithird_party/bearssl/src \
      -c "$f" -o "$obj"
  done
  arm-vita-eabi-ar rcs "$BSSL_OUT/libbearssl.a" "$BSSL_OUT"/*.o
fi

# gnu17: taiHEN's TAI_CONTINUE relies on unprototyped function pointers (gone in C23)
vita-libs-gen qmr/QuickMenuReborn.yml $OUT/qmrstub >/dev/null && make -s -C $OUT/qmrstub >/dev/null
QM_LIBS=""; QM_DEF=""
[ "$WITH_QM" = 1 ] && QM_DEF="-DWITH_QM" && QM_LIBS="-L$OUT/qmrstub -lQuickMenuReborn_stub_weak"

arm-vita-eabi-gcc $QM_DEF -std=gnu17 -Os -fno-builtin -ffunction-sections -fdata-sections \
  -Ithird_party/bearssl/inc \
  -Wl,-q -Wl,--gc-sections -Wl,--undefined=module_start -Wl,--undefined=module_stop -nostdlib -nostartfiles \
  -o $OUT/plugin.elf \
  plugin.c worker.c stage.c pace.c dl_sched.c jobs.c zipx.c md5.c plat_vita.c dl_vita.c tls_http.c vpk_vita.c notify_vita.c compat.c bgproxy.c proxy_vita.c hook_vita.c \
  "$BSSL_OUT/libbearssl.a" $QM_LIBS \
  -lz -lSceLibKernel_stub_weak -lSceSysmem_stub_weak -lSceIofilemgr_stub_weak -lSceKernelThreadMgr_stub_weak \
  -lSceRtc_stub_weak -lSceNet_stub_weak -lSceSysmodule_stub_weak \
  -lSceAppMgr_stub_weak -lSceCtrl_stub_weak -lSceProcessmgr_stub_weak -lScePromoterUtil_stub_weak -ltaihen_stub -lSceKernelModulemgr_stub_weak -lgcc

arm-vita-eabi-strip -g $OUT/plugin.elf
vita-elf-create -e exports.yml $OUT/plugin.elf $OUT/plugin.velf
vita-make-fself -c -a 0x2800000000000001 $OUT/plugin.velf $OUT/vitaforge_bg.suprx
ls -l $OUT/vitaforge_bg.suprx
