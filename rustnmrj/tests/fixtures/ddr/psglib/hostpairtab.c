#include <standard.h>

static int observe[] = {0, 2, 1, 3};
static int decouple[] = {0, 1, 0, 1};
static int edit[] = {0, 3, 2, 1};
static int receiver[] = {0, 2, 2, 0};

void pulsesequence(void)
{
    settable(t1, 4, observe);
    settable(t2, 4, decouple);
    settable(t3, 4, edit);
    settable(t4, 4, receiver);

    status(A);
    delay(d1);
    status(B);

    simpulse(2*pw, pw, t1, t2, rof1, 2e-6);
    simshaped_pulse("MRExcite", "MRExcite", 4*pw, 2*pw, t3, t2, rof1, rof2);
    simshaped_pulse("MRExcite", "MRExcite", 2*pw, 4*pw, t1, t3, rof1, rof2);
    simpulse(pw, 0, t1, zero, rof1, rof2);
    setreceiver(t4);
    status(C);
}
