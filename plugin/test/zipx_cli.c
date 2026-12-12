/* usage: zipx_cli <zip> <dest> <overwrite 0|1> [cancel|cancelN|count]
 * prints the zipx return code; with count/cancelN also the number of progress calls */
#include "../zipx.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static int calls, cancel_at;
static int cb(uint64_t done, uint64_t total, void *user)
{
	(void)done; (void)total; (void)user;
	calls++;
	return cancel_at && calls >= cancel_at;
}
int main(int argc, char **argv)
{
	if (argc < 4) return 99;
	const char *mode = argc > 4 ? argv[4] : "";
	int counting = !strcmp(mode, "count");
	if (!strcmp(mode, "cancel")) cancel_at = 1;
	else if (!strncmp(mode, "cancel", 6)) cancel_at = atoi(mode + 6);
	int rc = zipx_extract(argv[1], argv[2], atoi(argv[3]), (counting || cancel_at) ? cb : NULL, NULL);
	if (counting || cancel_at > 1) printf("%d %d\n", rc, calls);
	else printf("%d\n", rc);
	return 0;
}
