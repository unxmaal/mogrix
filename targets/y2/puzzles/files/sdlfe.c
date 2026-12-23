/*
 * sdlfe.c: a stub of the SDL2 front end for Simon Tatham's Puzzles. It fills
 * its window with one colour and ends when it is told to.
 */
#include <stdio.h>
#include <SDL.h>

int main(void)
{
    SDL_Window *window;
    SDL_Surface *screen;
    SDL_Event e;

    if (SDL_Init(SDL_INIT_VIDEO) < 0 ||
        !(window = SDL_CreateWindow("Puzzles", 0, 0, 480, 360,
                                    SDL_WINDOW_FULLSCREEN_DESKTOP)) ||
        !(screen = SDL_GetWindowSurface(window)) ||
        SDL_FillRect(screen, NULL, SDL_MapRGB(screen->format, 40, 40, 80)) ||
        SDL_UpdateWindowSurface(window)) {
        fprintf(stderr, "puzzles: %s\n", SDL_GetError());
        return 1;
    }
    while (SDL_WaitEvent(&e) && e.type != SDL_QUIT)
        ;
    SDL_Quit();
    return 0;
}
