#include <standard.h>

static int excitation[] = {0, 1, 0, 1};
static int receiver[] = {0, 2, 3, 1};

void pulsesequence(void)
{
    settable(t1, sizeof(excitation) / sizeof(excitation[0]), excitation);
    settable(t2, sizeof(receiver) / sizeof(receiver[0]), receiver);
    getelem(t1, ct, v1);
    setreceiver(t2);
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, v1, rof1, rof1);
    delay(d2);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
