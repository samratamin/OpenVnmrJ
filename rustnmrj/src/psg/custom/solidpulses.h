// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDPULSES_H
#define RUSTNMRJ_SOLIDPULSES_H

#include "standard.h"

typedef struct {
    char seqName[13];
    char ch[5];
    double t, a, of, dp[2];
    int n90, nelem, preset1, preset2;
} SHAPEPARS;

typedef struct {
    SHAPEPARS pars;
} SHAPE;

SHAPE getdfspulse(const char *name, double phase, double remainder, int record, int calculate);
SHAPE getsfspulse(const char *name, double phase, double remainder, int record, int calculate);
void _shape(SHAPE sweep, codeint phase);

#endif
