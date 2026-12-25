// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    MPSEQ lee_goldburg = getlg("lgH", 0, 52.25, 0.03, 1, 1);
    MPSEQ excitation = getpul("pulX", 0, lee_goldburg.phAccum, 0.0, 2, 1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _mpseqon(lee_goldburg, one);
    delay(lee_goldburg.t);
    _mpseqoff(lee_goldburg);
    _mpseqon(excitation, two);
    delay(excitation.t);
    _mpseqoff(excitation);
    rgpulse(pw, zero, 0.0, 0.0);
    rcvron();
    status(C);
}
