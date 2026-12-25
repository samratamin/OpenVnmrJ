/* SPDX-License-Identifier: Apache-2.0 */

#include "standard.h"
#include "solidstandard.h"

void pulsesequence(void)
{
    double refocus = 11.4e-6;
    DUTY duty = init_dutycycle();
    duty.dutyon = pw + refocus;
    duty.dutyoff = d1 + at;
    abort_dutycycle(update_dutycycle(duty), 10);

    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, oph, rof1, rof2);
    startacq(5e-6);
    acquire(np / 2.0, 1.0 / sw);
    delay(17e-6);
    rcvroff();
    obspwrf(1840);
    rgpulse(refocus, two, 2e-6, 4e-6);
    rcvron();
    delay(4.1e-6);
    acquire(np / 2.0, 1.0 / sw);
    endacq();
}
