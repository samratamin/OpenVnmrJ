// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDOBJECTS_H
#define RUSTNMRJ_SOLIDOBJECTS_H

#include "solidhhdec.h"
#include "soliddseq.h"

typedef struct {
    char seqName[16];
    char ch1[8];
    char ch2[8];
    double a1, a2;
    double pw1, pw2, pw3, pw4;
    double t1, t2, t3, t4;
} GP;

typedef struct {
    char seqName[16];
    char ch[8];
    double a, pw, r1, r2, r3, tau, t1, t2, dtaua, npa, npa1, cycles;
    double rtau, apdelay, dtau;
    codeint vcycles, vcount, vphase, vstep, istep, tstep, ta, tb, va, vb, vc;
    int q;
    codeint vcycles1, vcount1;
} WMPA;

WMPA gettoss4(const char *name);
WMPA gettoss5(const char *name);
void _toss4(WMPA train, codeint phase);
void _toss5(WMPA train, codeint phase);

WMPA getidref(const char *name);
void _idref(WMPA pulse, DSEQ decoupling, codeint phase);

WMPA getmrev8(const char *name);
void _mrev8(WMPA train, codeint phase);
WMPA getbr24(const char *name);
void _br24(WMPA train, codeint phase);
WMPA getxx(const char *name);
void _xx(WMPA train, codeint phase);
WMPA getxmx(const char *name);
void _xmx(WMPA train, codeint phase);
WMPA getswwhh4(const char *name);
void _swwhh4(WMPA train, codeint phase);
WMPA gethssmall(const char *name);
void _hssmall(WMPA train, codeint phase);
WMPA getwpmlg(const char *name);
void _wpmlg(WMPA train, codeint phase);
WMPA getwdumbo(const char *name);
WMPA getwdumbogen(const char *name, const char *coefficients);
void _wdumbo(WMPA train, codeint phase);
WMPA getwdumbot(const char *name);
void _wdumbot(WMPA train, codeint phase);

WMPA getcpmg(const char *name);
void _cpmg(WMPA train, codeint phase);

GP gethmqc(const char *name);
void _hmqc(GP pair, codeint ph1, codeint ph2, codeint ph3);

GP getinept(const char *name);
void _inept(GP pair, codeint ph1, codeint ph2, codeint ph3, codeint ph4);
void _ineptref(GP pair, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
               codeint ph5, codeint ph6);
void _ineptdec(GP pair, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
               MPDEC first, codeint dec_phase);
void _ineptrefdec(GP pair, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
                  codeint ph5, codeint ph6, MPDEC first, codeint first_phase,
                  MPDEC second, codeint second_phase);
void _ineptdec2(GP pair, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
                MPDEC first, codeint dec_phase, double short_width);
void _ineptrefdec2(GP pair, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
                   codeint ph5, codeint ph6, MPDEC first, codeint first_phase,
                   MPDEC second, codeint second_phase, double first_short, double second_short);

#endif
