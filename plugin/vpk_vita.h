#ifndef VF_VPK_VITA_H
#define VF_VPK_VITA_H

#include "zipx.h"

/* Extracts a VPK and promotes it into LiveArea via ScePromoterUtil.
 * Returns 0 on success, non-zero on failure. */
/* tid gets the installed TITLE_ID. */
int vpk_install(const char *vpk_path, zipx_progress cb, void *user, char tid[16]);

#endif
