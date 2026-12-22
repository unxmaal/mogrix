/* Where the game's data is: share/lbreakouthd in the app folder, which the
 * player names in MOGRIX_APP_DIR. Used by both the C and the C++ sources. */
#ifndef MOGRIX_DATADIR_H
#define MOGRIX_DATADIR_H

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static inline const char *mogrix_data_dir(void)
{
	static const char sub[] = "/share/lbreakouthd";
	static char *dir;

	if (!dir) {
		const char *app = getenv("MOGRIX_APP_DIR");
		if (!app || !*app) {
			fprintf(stderr, "lbreakouthd: MOGRIX_APP_DIR is not set\n");
			exit(1);
		}
		dir = (char *)malloc(strlen(app) + sizeof(sub));
		if (!dir) {
			fprintf(stderr, "lbreakouthd: out of memory\n");
			exit(1);
		}
		strcpy(dir, app);
		strcat(dir, sub);
	}
	return dir;
}

#endif
