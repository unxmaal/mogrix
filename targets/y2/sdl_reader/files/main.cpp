/* A window and nothing in it yet. */
#include <SDL.h>

int main(int, char**)
{
    SDL_Event event;
    SDL_Init(SDL_INIT_VIDEO);
    SDL_Window* window = SDL_CreateWindow("Reader", 0, 0, 480, 360, 0);
    SDL_Renderer* renderer = SDL_CreateRenderer(window, -1, 0);
    SDL_SetRenderDrawColor(renderer, 255, 255, 255, 255);
    SDL_RenderClear(renderer);
    SDL_RenderPresent(renderer);
    while (SDL_WaitEvent(&event) && event.type != SDL_QUIT)
        ;
    return 0;
}
