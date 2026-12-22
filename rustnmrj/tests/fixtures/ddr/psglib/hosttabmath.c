#include <standard.h>

void pulsesequence(void)
{
    static int transmit[4] = {0, 2, 2, 0};
    static int receive[4] = {0, 0, 2, 2};
    static int adjustment[2] = {-1, 1};

    settable(t1, 4, transmit);
    settable(t2, 4, receive);
    settable(t3, 2, adjustment);
    if (getval("phase") == 2.0)
        tsadd(t1, 1, 4);
    ttadd(t1, t3, 4);
    tsmult(t2, 2, 0);
    tsdiv(t2, 2, 4);
    ttsub(t2, t3, 4);
    getelem(t1, ct, v1);
    setreceiver(t2);

    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, v1, rof1, rof2);
    delay(d2);
    status(C);
}
