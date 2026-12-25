// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    SHAPE prepare = getpulse("tilt1H", 17.25, -0.5, 1, 1);
    SHAPE finish = getpulse("tilt2H", 0.0, 0.0, 2, 0);
    strcpy(prepare.pars.ch, "dec");
    strcpy(finish.pars.ch, "obs");
    finish = update_shape(finish, prepare.pars.phAccum, prepare.pars.phInt, 2);

    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _shape(prepare, one);
    _shape(finish, three);
    rgpulse(pw, two, 2e-6, 2e-6);
    rcvron();
    status(C);
}
