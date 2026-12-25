#include "standard.h"
#include "solidstandard.h"

void pulsesequence(void)
{
    DUTY duty = init_dutycycle();
    duty.dutyon = pw;
    duty.dutyoff = d1;
    duty.c1 = 0;
    duty.t1 = rof1 + rof2;
    abort_dutycycle(update_dutycycle(duty), 10.0);

    int receiver[4] = {0, 2, 1, 3};
    settable(t1, 4, receiver);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(getval("tpwr"));
    obspwrf(getval("tpwrf"));
    rgpulse(pw, t1, rof1, rof2);
    status(C);
}
