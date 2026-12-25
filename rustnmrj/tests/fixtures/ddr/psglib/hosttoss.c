// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    static int echo[] = {0, 2, 1, 3};
    setvvarnumber(30);
    settablenumber(10);
    int five = getval("tossTest") > 0.0;
    WMPA train = five ? gettoss5("tossX") : gettoss4("tossX");
    settable(t1, 4, echo);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    rgpulse(pw, t1, 2e-6, 2e-6);
    if (five) {
        obsstepsize(360.0 / 65536.0);
        _toss5(train, t1);
        xmtrphase(zero);
    } else {
        _toss4(train, t1);
    }
    rcvron();
    status(C);
}
