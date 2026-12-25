// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDPULSES_H
#define RUSTNMRJ_SOLIDPULSES_H

#include "standard.h"

typedef struct {
    char seqName[MAXSTR];
    char ch[5];
    double t, a, of, dp[2];
    double phAccum, phInt;
    int n90, nelem, preset1, preset2, nRec, calc;
    double initial_phase, initial_remainder;
    int constant_amplitude;
} SHAPEPARS;

typedef struct {
    SHAPEPARS pars;
} SHAPE;

SHAPE getpulse(const char *name, double phase, double remainder, int record, int calculate);
SHAPE update_shape(SHAPE pulse, double phase, double remainder, int record);
SHAPE getdfspulse(const char *name, double phase, double remainder, int record, int calculate);
SHAPE getsfspulse(const char *name, double phase, double remainder, int record, int calculate);
void _shape(SHAPE sweep, codeint phase);

#endif
