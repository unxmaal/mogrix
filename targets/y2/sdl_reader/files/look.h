/* The look of our own apps, after Reborn's Mosaic skin: flat squares in black,
   bone and orange. Part of the mogrix port of SDL Reader; AGPL-3.0. */
#ifndef MOGRIX_LOOK_H
#define MOGRIX_LOOK_H

namespace look
{
constexpr int kBack = 0x0e0c09, kPanel = 0x17140f, kLine = 0x4a4336,
              kMuted = 0xa39880, kBone = 0xece2c9, kOrange = 0xff6a1a,
              kAmber = 0xffb070;
/* The black edge round everything, the gap between tiles, the height of those
   at the top, and where the wide one ends. */
constexpr int kEdge = 12, kGap = 4, kHead = 70, kSplit = 312;
constexpr int kSquare = 10, kSquareStep = 12;
/* Beside the book fonts, which the settings list. */
constexpr char kBold[] = "/share/reader/look/Jost-Bold.ttf";
constexpr char kMedium[] = "/share/reader/look/Jost-Medium.ttf";
} // namespace look

#endif
