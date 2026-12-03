#include "vpk_vita.h"

int vpk_install(const char *vpk_path, zipx_progress cb, void *user, char tid[16])
{
	(void)vpk_path; (void)cb; (void)user; tid[0] = 0;
	return 0;
}
