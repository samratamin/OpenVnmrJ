// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDMPSEQS_H
#define RUSTNMRJ_SOLIDMPSEQS_H

#include "standard.h"

typedef struct {
    char ch[8];
    char seqName[16];
    double a;
    double t;
    double telem;
    int nelem;
    int n90;
    int calc, nRec, iSuper, initial_supercycle, homonuclear, plain;
    double phAccum, phInt, initial_phase, initial_remainder;
} MPSEQ;

MPSEQ getlg(const char *name, int supercycle, double phase, double remainder,
            int record, int calculate);
MPSEQ getpul(const char *name, int supercycle, double phase, double remainder,
             int record, int calculate);
MPSEQ getpostc6(const char *name, int supercycle, double phase, double remainder,
                int record, int calculate);
MPSEQ getpostc7(const char *name, int supercycle, double phase, double remainder,
                int record, int calculate);
MPSEQ getspc5(const char *name, int supercycle, double phase, double remainder,
              int record, int calculate);
MPSEQ getfslg(const char *name, int supercycle, double accumulated_phase,
             double remainder, int record, int calculate);
MPSEQ getpmlg(const char *name, int supercycle, double phase, double remainder,
              int record, int calculate);
MPSEQ getdumbo(const char *name, int supercycle, double phase, double remainder,
               int record, int calculate);
MPSEQ getpmlgxmx(const char *name, int supercycle, double phase, double remainder,
                 int record, int calculate);
MPSEQ getdumboxmx(const char *name, int supercycle, double phase, double remainder,
                 int record, int calculate);
MPSEQ getsamn(const char *name, int supercycle, double phase, double remainder,
             int record, int calculate);
MPSEQ update_mpseq(MPSEQ seq, int supercycle, double phase, double remainder, int record);
void _mpseqon(MPSEQ seq, codeint phase);
void _mpseqoff(MPSEQ seq);

#endif
