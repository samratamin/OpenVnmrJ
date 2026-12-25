// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDHHDEC_H
#define RUSTNMRJ_SOLIDHHDEC_H

#include "solidmpseqs.h"

typedef struct {
    char seqName[16];
    char mpsName[16];
    char dm[4];
    char seq[14];
    MPSEQ mps;
    double t;
} MPDEC;

MPDEC getmpdec(const char *name, int supercycle, double accumulated_phase,
             double remainder, int record, int calculate);

#endif
