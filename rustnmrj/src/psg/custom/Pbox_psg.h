// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef PBOX_PSG_H
#define PBOX_PSG_H

#include "standard.h"

typedef struct {
    int np, ok;
    double pw, pwr, pwrf, dres, dmf, dcyc, B1max, af;
    char name[MAXSTR];
} shape;

shape getRsh(const char *name);
shape getRshape(const char *parameter);
shape getDsh(const char *name);
shape getDshape(const char *parameter);
void fixname(char *name);

void pbox_pulse(shape *pulse, codeint phase, double before, double after);
void pbox_decpulse(shape *pulse, codeint phase, double before, double after);
void pbox_simpulse(shape *observe, shape *decouple, codeint first, codeint second,
                   double before, double after);
void pbox_xmtron(shape *waveform);
void pbox_xmtroff(void);
void pbox_decon(shape *waveform);
void pbox_decoff(void);
void pbox_spinlock(shape *waveform, double duration, codeint phase);
void pbox_decspinlock(shape *waveform, double duration, codeint phase);

#endif
