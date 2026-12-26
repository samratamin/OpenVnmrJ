/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>

static int phases[] = {0, 2, 1, 3};
static double initial_d2;
static int generated;

void pulsesequence(void)
{
    double mode = getval("rnrfmode");
    if (ix == 1) initial_d2 = d2;
    ++generated;
    settable(t1, 4, phases);
    if ((int)getval("phase") == 2) tsadd(t1, 1, 4);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(35);
    char flag[MAXSTR];
    getstr("rnrfstr", flag);
    double fine = flag[2] == 0 ? 1500.0 : 1200.0;
    if (phase1 < 0) fine += 250.0;
    obspwrf(fine);
    decpower(33);
    decpwrf(1200);
    dec2power(40);
    dec2pwrf(1300);
    dec2rgpulse(4.0e-6, t1, 0.0, 0.0);
    delay(d2 - initial_d2 + 10.0e-6);
    rgpulse(3.0e-6, zero, 0.0, 0.0);
    if (mode > 0.0) {
        dec2unblank();
        if (mode > 1.0) dec2prgon("waltz16", 90.0e-6, 90.0);
        dec2on();
    }
    obsblank();
    delay(getval("rnrd") * 1.0e-6);
    startacq(getval("rnad") * 1.0e-6);
    acquire(np, 1.0 / sw);
    endacq();
    if (mode > 0.0) {
        dec2off();
        if (mode > 1.0) dec2prgoff();
        dec2blank();
    }
    obsunblank();
}
