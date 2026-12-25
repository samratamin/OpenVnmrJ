// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    MPDEC first = getmpdec("hdec1H", 0, 0.0, 0.0, 1, 1);
    MPDEC second = getmpdec("hdec2H", 0, 0.0, 0.0, 1, 1);
    MPDEC third = getmpdec("hdec3H", 0, 0.0, 0.0, 1, 1);
    strcpy(first.mps.ch, "dec");
    strcpy(second.mps.ch, "obs");
    strcpy(third.mps.ch, "dec");
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _mpseqon(first.mps, one);
    delay(first.mps.t);
    _mpseqoff(first.mps);
    _mpseqon(second.mps, two);
    delay(second.mps.t);
    _mpseqoff(second.mps);
    _mpseqon(third.mps, three);
    delay(third.mps.t);
    _mpseqoff(third.mps);
    rgpulse(pw, zero, 2e-6, 2e-6);
    rcvron();
    status(C);
}
