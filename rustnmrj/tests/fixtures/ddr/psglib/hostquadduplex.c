#include "standard.h"
#include "solidstandard.h"

void pulsesequence(void)
{
    int receiver[4] = {0, 2, 1, 3};
    DUTY duty = init_dutycycle();
    duty.dutyon = 3 * pw;
    duty.dutyoff = d1;
    abort_dutycycle(update_dutycycle(duty), 10.0);

    settable(t1, 4, receiver);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(getval("tpwr"));
    obspwrf(getval("tpwrf"));
    decpower(getval("dpwr"));
    decpwrf(getval("dpwrf"));
    decrgpulse(pw / 2, one, rof1, rof2);
    simpulse(pw, pw * 1.5, t1, two, rof1, rof2);
    status(C);
}
