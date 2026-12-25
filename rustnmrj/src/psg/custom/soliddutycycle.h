// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDDUTYCYCLE_H
#define RUSTNMRJ_SOLIDDUTYCYCLE_H

typedef struct {
    double duty;
    double dutyon;
    double dutyoff;
    int c1;
    double t1;
    int c2;
    double t2;
    int c3;
    double t3;
    int c4;
    double t4;
    int c5;
    double t5;
    int c6;
    double t6;
    int c7;
    double t7;
    int c8;
    double t8;
} DUTY;

DUTY init_dutycycle(void);
DUTY update_dutycycle(DUTY duty);
double abort_dutycycle(DUTY duty, double percent);

#endif
