# Original four-trace VNMR processing references

The synthetic FID has eight indirect increments and 32 complex samples
per direct trace. Each increment has four distinct complex traces in
recorded acquisition order. The saved parameters derive from the Apache
2.0 OpenVnmrJ `gHMBCmeAD` template. The paired variants use the same
four traces with the two receiver-selection coefficient vectors.

The grids were generated offline by the original Linux Vnmrbg binary.
They cover the stock and asymmetric coefficient matrices, raw `ptype`
and the default sign, the stock `wft2da` wrapper, and independent X and
Y receiver selection. Time-domain solvent filtering was disabled in the
saved parameters. The compared data include all four quadratures.

`gHMBCmeAD_process` is the unmodified OpenVnmrJ macro, distributed under
Apache-2.0. See [NOTICE.md](../../../NOTICE.md) for attribution.
