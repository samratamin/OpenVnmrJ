// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_PBOXPULSE_H
#define RUSTNMRJ_PBOXPULSE_H

#include "standard.h"

typedef struct {
    char seqName[13];
    char ch[8];
    char wv[64];
    char pattern[48];
    double db, a, pw, t1, t2, of, st, ph, fla;
    int nRec, calc;
} PBOXPULSE;

PBOXPULSE getpboxpulse(const char *name, int record, int calculate);
PBOXPULSE update_PBOXPULSE(PBOXPULSE pulse, int record);
void _pboxpulse(PBOXPULSE pulse, codeint phase);
void _pboxsimpulse(PBOXPULSE first, PBOXPULSE second, codeint first_phase, codeint second_phase);
void _pboxsim3pulse(PBOXPULSE first, PBOXPULSE second, PBOXPULSE third,
                    codeint first_phase, codeint second_phase, codeint third_phase);

#endif
