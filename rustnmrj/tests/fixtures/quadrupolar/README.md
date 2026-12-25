# Quadrupolar processing reference data

These synthetic FIDs were processed with the original OpenVnmrJ `Vnmrbg`
using their saved `daslp` values. `mqmas-shear` uses paired acquisition
and `wft2d('ptype','not2dc',1,0,0,0,0,0,1,0)`. `stmas-whole` uses
saved `phase=0` and `wft2d('not2dc',1,0,0,1)`. The test compares all
four quadratures of each point with the original data file.
