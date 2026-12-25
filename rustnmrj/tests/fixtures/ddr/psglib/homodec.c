// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    MPDEC program = getmpdec("hdec1H", 0, 0.0, 0.0, 0, 1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    if (!strcmp(program.dm, "y")) {
        _mpseqon(program.mps, one);
        delay(program.mps.t);
        _mpseqoff(program.mps);
    }
    rgpulse(pw, two, 2e-6, 2e-6);
    rcvron();
    status(C);
}
