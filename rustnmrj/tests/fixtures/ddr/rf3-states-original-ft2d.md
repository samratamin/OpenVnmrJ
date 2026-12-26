# Original ft2d of synthetic RF3 States data

The reference grid comes from the OpenVnmrJ `Vnmrbg` executable in an
Ubuntu container with networking disabled. The six synthetic DDR FIDs
use the same layout and sample values as the RustNMRJ loopback simulator.
Each 1,024-real-point FID starts with four floating-point values,
`42 + zero-based FID index, 1.5, -1, -0.25`, followed by zeros.
Each FID has eight transients. The saved sequence settings come from
`400mr-rf3-rnrf2drx-unequal.par`.

The original command is `ft2d('ntype','not2dc',1,0,0,0,0,0,1,0)`.
Both Fourier axes have zero phase and use `fn=1024` and `fn1=64`.
The archived `datdir/data` is the original 512 by 32 quadrature grid.
The synthetic FIDs exercise archive and numerical implementation
compatibility independently of the RF pulse-physics qualification.
