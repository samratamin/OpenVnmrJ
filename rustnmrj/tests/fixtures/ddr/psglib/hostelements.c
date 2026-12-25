// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

static int observe_phases[] = {0, 2, 0, 2};
static int receiver_phases[] = {0, 2, 1, 3};

void pulsesequence(void)
{
    if (ix != 2 * d2_index + phase1 || ni != 3)
        abort_message("Incorrect saved States element index");
    if (roundphase(-0.75, 0.5) != 359.5 || roundcycle(-1.0, 0.5, 4.0) != 3.0)
        abort_message("Incorrect Solidspack phase rounding");

    settablenumber(59);
    codeint observe = settablename(4, observe_phases);
    codeint receiver = settablename(4, receiver_phases);
    setreceiver(receiver);
    setvvarnumber(36);
    codeint correction = initphase(phase1 == 2 ? -10.5 : 2.0 * d2_index, 0.5);
    codeint proton = setvvarname();
    add(proton, one, proton);

    status(A);
    delay(d1);
    status(B);
    obspwrf(3010);
    decpwrf(2445);
    obsstepsize(0.5);
    xmtrphase(correction);
    decrgpulse(8.3e-6, proton, rof1, rof2);
    delay(d2);
    rgpulse(pw, observe, rof1, rof2);
    xmtrphase(zero);
    status(C);
}
