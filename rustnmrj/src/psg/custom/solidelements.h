// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDELEMENTS_H
#define RUSTNMRJ_SOLIDELEMENTS_H

#include "standard.h"

void _obsdoffset(double seconds, double offset);
void _decdoffset(double seconds, double offset);
void settablenumber(int table);
codeint settablename(int count, int *values);
void setvvarnumber(int variable);
codeint setvvarname(void);
codeint initphase(double phase, double step);
double roundoff(double value, double resolution);
double roundphase(double value, double resolution);
double roundphaseinc(double value, double resolution);
double roundcycle(double value, double resolution, double cycle);
double roundamp(double value, double resolution);

#endif
