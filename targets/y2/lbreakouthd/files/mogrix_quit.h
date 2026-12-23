/* Added by mogrix. The player can ask the game to quit, or hide it, at any
 * moment. The game throws the events away (every fade, message and dialog
 * flushes the queue), so both are noted when they are posted, and everything
 * that waits asks here. */
#ifndef MOGRIX_QUIT_H_
#define MOGRIX_QUIT_H_

#include <SDL2/SDL.h>

struct MogrixAsked {
	bool quit;   /* stays set */
	bool hidden; /* until a button is pressed or mogrix_take_hidden() */
};

inline MogrixAsked &mogrix_asked()
{
	static MogrixAsked asked;
	return asked;
}

inline int SDLCALL mogrix_note_event(void *, SDL_Event *event)
{
	if (event->type == SDL_QUIT)
		mogrix_asked().quit = true;
	else if (event->type == SDL_WINDOWEVENT &&
			event->window.event == SDL_WINDOWEVENT_HIDDEN)
		mogrix_asked().hidden = true;
	else if (event->type == SDL_KEYDOWN) /* seen again, and in use */
		mogrix_asked().hidden = false;
	return 0;
}

/* Call once, right after SDL_Init. */
inline void mogrix_watch_events()
{
	SDL_AddEventWatch(mogrix_note_event, NULL);
	if (SDL_HasEvent(SDL_QUIT))
		mogrix_asked().quit = true;
}

/* Whether the game is to quit. The events are read first: SDL_PollEvent does
 * not read them while older ones are waiting. */
inline bool mogrix_quit_asked()
{
	SDL_PumpEvents();
	return mogrix_asked().quit;
}

/* Whether the window was hidden, with no button pressed since, and not yet
 * taken. So hiding a menu or a prompt, which pause anyway, does not pause the
 * game that is started or resumed from it. */
inline bool mogrix_take_hidden()
{
	bool hidden = mogrix_asked().hidden;
	mogrix_asked().hidden = false;
	return hidden;
}

#endif /* MOGRIX_QUIT_H_ */
