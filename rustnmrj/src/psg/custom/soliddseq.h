// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDDSEQ_H
#define RUSTNMRJ_SOLIDDSEQ_H

#include "standard.h"

typedef struct {
    char ch[MAXSTR];
    double a, pw, ph, alp;
    int preset1, preset2;
    double offstdelay;
} DSEQ_RF;

typedef struct {
    char seq[MAXSTR];
    char suffix[16];
    DSEQ_RF t, s, r, w, p;
} DSEQ;

DSEQ getdseq(const char *suffix);
DSEQ adj_dseq(DSEQ sequence, double *before, double *after, int start, int stop);
void _dseqon(DSEQ sequence);
void _dseqoff(DSEQ sequence);

#endif
