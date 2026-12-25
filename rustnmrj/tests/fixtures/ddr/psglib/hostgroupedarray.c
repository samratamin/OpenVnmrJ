// SPDX-License-Identifier: Apache-2.0

#include <standard.h>

void pulsesequence(void)
{
    static int phases[] = {0, 2, 1, 3};
    settable(t1, 4, phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    obspwrf(getval("aArray"));
    if (ix > 2)
        txphase(two);
    rgpulse(pw, t1, rof1, rof2);
    rcvron();
    status(C);
}
