/* Added by mogrix. A turn of the wheel is many events, and a loop that draws
 * a picture for each falls behind on a slow player. So a loop asks here before
 * it draws: not while input is waiting, unless it has handled input for
 * MOGRIX_LONGEST_BURST ms since the last picture. */
#ifndef MOGRIX_PACE_H_
#define MOGRIX_PACE_H_

#include <SDL2/SDL.h>

#define MOGRIX_LONGEST_BURST 50

class MogrixPace {
	Uint64 since; /* when a picture was first put off, or 0 */
public:
	MogrixPace() : since(0) {}

	/* The time is counted from there and not from the last picture, which
	 * may itself take that long to draw. */
	bool drawNow()
	{
		SDL_PumpEvents();
		if (SDL_HasEvents(SDL_FIRSTEVENT, SDL_LASTEVENT)) {
			Uint64 now = SDL_GetTicks64();
			if (since == 0)
				since = now;
			if (now - since < MOGRIX_LONGEST_BURST)
				return false;
		}
		since = 0;
		return true;
	}
};

#endif /* MOGRIX_PACE_H_ */
