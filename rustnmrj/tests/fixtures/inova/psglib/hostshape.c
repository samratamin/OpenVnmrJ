#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    status(C);
    shaped_pulse("HostShape", pw, oph, rof1, rof2);
}
