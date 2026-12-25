#include <standard.h>

static int phases[] = {0, 2, 1, 3};

void pulsesequence(void)
{
    settable(t1, 4, phases);
    setreceiver(t1);
    statusdelay(A, d1);
    sp1on();
    delay(2e-6);
    sp1off();
    status(B);
    rcvroff();
    rgpulse(pw, t1, rof1, rof2);
    rcvron();
    delay(10e-6);
    rcvroff();
    delay(10e-6);
    rcvron();
    statusdelay(C, 10e-6);
}
