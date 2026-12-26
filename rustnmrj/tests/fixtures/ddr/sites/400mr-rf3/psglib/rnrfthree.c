/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>

static int phases[] = {0, 2, 1, 3};

void pulsesequence(void)
{
    double width = getval("rnrf3width") * 1.0e-6;
    double gated = getval("rnrf3gate") * 1.0e-6;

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
    dec2rgpulse(width, t1, 1.0e-6, 2.0e-6);
    if (gated > 0.0) {
        dec2on();
        delay(gated);
        dec2off();
    }
    dec2blank();
    rgpulse(3.0e-6, zero, 0.0, 0.0);
    status(C);
}
