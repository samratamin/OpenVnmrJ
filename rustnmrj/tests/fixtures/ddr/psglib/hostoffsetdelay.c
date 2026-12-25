// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    status(B);
    obspower(44.0);
    decpower(28.0);
    obspwrf(1280);
    decpwrf(1150);

    _obsdoffset(12e-6, 1280);
    rgpulse(pw, one, 2e-6, 2e-6);
    obsoffset(tof);

    decon();
    _decdoffset(9e-6, -400);
    _decdoffset(3e-6, 300);
    decoff();
    decoffset(dof);

    decprgon("waltz16", 24e-6, 90.0);
    decon();
    _decdoffset(18e-6, -225);
    _obsdoffset(15e-6, -610);
    rgpulse(9e-6, two, 2e-6, 2e-6);
    obsoffset(tof);
    decprgoff();
    decoff();

    _decdoffset(7e-6, 0);
    status(C);
}
