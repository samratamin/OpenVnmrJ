// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    static int phases[] = {0, 2, 1, 3};
    setvvarnumber(30);
    settablenumber(10);
    WMPA sequence = getswwhh4("swwhh4X");
    settable(t1, 4, phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    startacq(5.0e-6);
    rcvroff();
    rgpulse(pw, t1, 2e-6, 2e-6);
    _swwhh4(sequence, t1);
    endacq();
    obsunblank();
    decunblank();
}
