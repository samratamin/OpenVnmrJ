/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>

static int phases[] = {0, 2, 1, 3};

void pulsesequence(void)
{
    settable(t1, 4, phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(35);
    obspwrf(1600);
    rgpulse(3.0e-6, t1, 0.0, 0.0);
    if (ix == 1) dec2unblank();
    status(C);
}
