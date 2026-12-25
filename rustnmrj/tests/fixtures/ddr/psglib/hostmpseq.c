// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    MPSEQ fslg = getfslg("fslgH", 0, 0.0, 0.0, 1, 0);
    fslg.nelem = (int)getval("nHfslg") * 3;
    fslg = update_mpseq(fslg, 0, 28.0, -1.25, 1);

    MPSEQ pmlg = getpmlgxmx("pmlgH", 1, fslg.phAccum, fslg.phInt, 2, 1);
    strcpy(pmlg.ch, "obs");
    MPSEQ dumbo = getdumboxmx("dumboH", 0, pmlg.phAccum, pmlg.phInt, 3, 1);
    MPSEQ sam = getsamn("samH", 0, dumbo.phAccum, dumbo.phInt, 4, 1);
    strcpy(sam.ch, "obs");

    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _mpseqon(fslg, one);
    delay(fslg.t);
    _mpseqoff(fslg);
    _mpseqon(pmlg, two);
    delay(pmlg.t);
    _mpseqoff(pmlg);
    _mpseqon(dumbo, three);
    delay(dumbo.t);
    _mpseqoff(dumbo);
    _mpseqon(sam, zero);
    delay(sam.t);
    _mpseqoff(sam);
    rgpulse(pw, two, 2e-6, 2e-6);
    rcvron();
    status(C);
}
