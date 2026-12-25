// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    static int first[] = {0, 0, 2, 2};
    static int carbon[] = {1, 3, 1, 3};
    static int last[] = {1, 1, 3, 3};
    GP transfer = gethmqc("hmqcHX");
    settable(t1, 4, first);
    settable(t2, 4, carbon);
    settable(t3, 4, last);
    if (phase1 == 2)
        tsadd(t1, 1, 4);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _hmqc(transfer, t1, t2, t3);
    rcvron();
    status(C);
}
