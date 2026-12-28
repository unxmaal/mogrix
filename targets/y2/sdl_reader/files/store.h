/* What is kept between two runs. Part of the mogrix port of SDL Reader;
   AGPL-3.0. */
#ifndef MOGRIX_STORE_H
#define MOGRIX_STORE_H

#include "book.h"

#include <cstdint>
#include <string>

/* Puts `text` in place of the file's old content, all of it or none of it,
   also if the power fails. */
bool writeFile(const std::string& path, const std::string& text);

/* The same without waiting for it: a full card or a busy one takes half a
   second and more. finishWriting waits until all of it is done. */
void writeLater(const std::string& path, const std::string& text);
void finishWriting();

/* The place in a book, which is known by its file's name and size: the same
   book may come from another path, and the player gives none. */
Place loadPlace(const std::string& name, int64_t size);
void savePlace(const std::string& name, int64_t size, const Place& place);

#endif
