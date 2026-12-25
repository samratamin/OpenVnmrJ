// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDCONTACT_H
#define RUSTNMRJ_SOLIDCONTACT_H

#include "standard.h"

typedef struct {
    char seqName[64];
    char ch[MAXSTR], sh[MAXSTR], fr[MAXSTR], to[MAXSTR];
    double a1, a2, d, b, t, of;
    int preset1, preset2, preset3, n, n90;
} CP;

CP getcp(const char *name, double phase, double residual, int record, int calculate);
void _cp_(CP contact, codeint from_phase, codeint to_phase);

#endif
