#pragma once
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Probe PKG content type without unpacking.
 * @return 1 if PSP/PSX (Adrenaline path), 0 if Vita or other, -1 on I/O/parse error
 */
int psp_pkg_probe_is_psp_psx(const char* pkg_path);

/**
 * Unpack a PSP or PSX retail PKG into Adrenaline layout under partition root.
 *
 * @param pkg_path   Full path to .pkg on device
 * @param partition  e.g. "ux0:"
 * @param as_iso     0 = Folder/PBP (default): PSP → GAME/<ID>/EBOOT.PBP
 *                   1 = ISO: PSP → ISO/*.iso (pkg2zip eboot→iso)
 *                   PSX always uses GAME folder.
 * @param out_path   Optional buffer for primary install path
 * @param out_path_sz
 * @return 0 on success, -1 on failure (see pkg2zip_last_error())
 */
int psp_pkg_unpack_to_pspemu(const char* pkg_path, const char* partition, int as_iso,
                             char* out_path, unsigned out_path_sz);

const char* pkg2zip_last_error(void);

/* Returns non-zero to cancel the unpack. */
typedef int (*pkg2zip_progress_cb)(uint64_t done, uint64_t total);
void pkg2zip_set_progress_callback(pkg2zip_progress_cb cb);

#ifdef __cplusplus
}
#endif
