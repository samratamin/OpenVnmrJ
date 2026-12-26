/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>

static int phases[] = {0, 2, 1, 3};

void pulsesequence(void)
{
    double width = getval("rnrf3width") * 1.0e-6;
    double gated = getval("rnrf3gate") * 1.0e-6;
    double offset = getval("rnrf3offset");

    settable(t1, 4, phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(35);
    obspwrf(1600);
    decpower(33);
    decpwrf(1200);
    dec2power(44);
    dec2pwrf(1300);
    dec2unblank();
    dec2phase(t1);
    if (ix == 1) {
        dec2stepsize(1.0);
    }
    dcplr2phase(one);
    dec2offset(dof2 + offset);
    dec2shaped_pulse("gauss", width, t1, 1.0e-6, 2.0e-6);
    dec2offset(dof2);
    dcplr2phase(zero);
    if (gated > 0.0) {
        dec2on();
        delay(gated);
        dec2off();
    }
    dec2blank();
    rgpulse(3.0e-6, zero, 0.0, 0.0);
    status(C);
}
