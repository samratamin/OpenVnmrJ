/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>

static int phases[] = {0, 2, 1, 3};

void pulsesequence(void)
{
    double duration = getval("rnprogram") * 1.0e-6;
    settable(t1, 4, phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(35);
    obspwrf(1600);
    decpower(33);
    decpwrf(1200);
    dec2power(40);
    dec2pwrf(1300);
    if (duration > 0.0) {
        if (ix == 1) dec2unblank();
        dec2prgon("waltz16", 90.0e-6, ix == 1 ? 90.0 : 45.0);
        dec2on();
        delay(duration);
        dec2off();
        dec2prgoff();
        if (ix == (int)getval("arraydim")) dec2blank();
    }
    rgpulse(3.0e-6, zero, 0.0, 0.0);
    status(C);
}
