// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#include "Pbox_psg.h"
#include "pboxpulse.h"
#include "soliddutycycle.h"
#include "soliddseq.h"
#include "solidelements.h"
#include "solidcontact.h"
#include "solidmpseqs.h"
#include "solidpulses.h"
#include "solidhhdec.h"
#include "solidobjects.h"
#include "string.h"
#include <stdarg.h>

#define HOST(name) __attribute__((import_module("psg"), import_name(name)))

HOST("define_pbox_shape") void psg_define_pbox_shape(const char *name, double width, double offset, double phase);
HOST("pbox_header") int psg_pbox_header(const char *name, int decoupling, double *values);
HOST("number") double psg_number(const char *name, int required);
HOST("element") int psg_element(int part);
HOST("transmitters") int psg_transmitters(void);
HOST("text") void psg_text(const char *name, char *result);
HOST("arrayed") int psg_arrayed(const char *parameter);
HOST("parameter_active") int psg_parameter_active(const char *name, int tree);
HOST("parameter_array") int psg_parameter_array(const char *name, double *values, int bytes);
HOST("table") void psg_table(codeint table, int count, const int *values);
HOST("load_table") int psg_load_table(const char *name);
HOST("table_math") void psg_table_math(int op, codeint table, int value, int modulus, int from_table);
HOST("table_element") void psg_table_element(int operation, codeint table, codeint index, codeint reg);
HOST("loop_begin") int psg_loop_begin(codeint count, codeint counter);
HOST("loop_end") void psg_loop_end(codeint counter);
HOST("branch") void psg_branch(int operation, codeint register_index);
HOST("set_phase") void psg_set_phase(int channel, codeint phase, int fine);
HOST("phase_step") void psg_phase_step(int channel, double step);
HOST("rotor_sync") void psg_rotor_sync(codeint count);
HOST("xgate") void psg_xgate(double count);
HOST("vdelay") void psg_vdelay(int units, codeint variable);
HOST("program_start") void psg_program_start(int channel, const char *name,
                                            double width90, double resolution);
HOST("spinlock") void psg_spinlock(int channel, const char *name, double width90,
                                    double resolution, codeint phase, int cycles);
HOST("program_stop") void psg_program_stop(int channel);
HOST("coherent_train_start") void psg_coherent_train_start(int channel, const char *name, int record,
                                                              int repeats, int supercycle, double phase,
                                                              double remainder);
HOST("coherent_train_info") void psg_coherent_train_info(const char *name, int repeats, int supercycle,
                                                            double phase, double remainder,
                                                            double result[3]);
HOST("sweep_start") void psg_sweep_start(int channel, const char *name);
HOST("offset_pulse_start") void psg_offset_pulse_start(int channel, const char *name, int record,
                                                        double width, double offset, double phase,
                                                        double remainder);
HOST("offset_pulse_phase") double psg_offset_pulse_phase(double width, double offset, double phase,
                                                         double remainder);
HOST("homonuclear_duration") double psg_homonuclear_duration(int index);
HOST("homonuclear_start") void psg_homonuclear_start(int channel, int index, int record);
HOST("contact") void psg_contact(int channel, int fixed, const char *name, int programmed, double mean,
                                          double span, double slope, double offset, double duration);
HOST("solid_dseq_on") void psg_solid_dseq_on(int channel, const char *suffix, const char *mode,
                                           double power, double width, double phase, double increment, int preset);
HOST("solid_dseq_off") void psg_solid_dseq_off(int channel, int preset);
HOST("transmit_gate") void psg_transmit_gate(int channel, int on);
HOST("status") void psg_status(int block);
HOST("archive_command") void psg_archive_command(const char *command, double number);
HOST("receiver_phase") void psg_receiver_phase(codeint register_index);
HOST("receiver_step") void psg_receiver_step(double step);
HOST("receiver_gate") void psg_receiver_gate(int on);
HOST("spare_line") void psg_spare_line(int line, int on);
HOST("startacq") void psg_startacq(double delay);
HOST("acquire") void psg_acquire(double points, double dwell);
HOST("dumbo_fine_phases") void psg_dumbo_fine_phases(int *phases);
HOST("dumbo_fourier_phases") void psg_dumbo_fourier_phases(
    int steps, int supercycle, const double *coefficients, int *phases);
HOST("adc_window") void psg_adc_window(double points, double tail);
HOST("endacq") void psg_endacq(void);
HOST("delay") void psg_delay(double seconds);
HOST("fine_power") void psg_fine_power(int channel, double amplitude);
HOST("variable_fine_power") void psg_variable_fine_power(int channel, int register_number);
HOST("variable_fine_step") void psg_variable_fine_step(int channel, double step);
HOST("coarse_power") void psg_coarse_power(int channel, double power);
HOST("carrier_offset") void psg_carrier_offset(int channel, double offset);
HOST("offset_delay") void psg_offset_delay(int channel, double seconds, double offset);
HOST("amplifier_blank") void psg_amplifier_blank(int channel, int blank);
HOST("pulse_pair") void psg_pulse_pair(const char *obs_shape, const char *dec_shape,
                                      double observe, double decouple,
                                      codeint first, codeint second, double before, double after);
HOST("pulse_triplet") void psg_pulse_triplet(
    double observe_width, double first_width, double second_width,
    codeint observe_phase, codeint first_phase, codeint second_phase, double before, double after);
HOST("shaped_triplet") void psg_shaped_triplet(
    const char *observe, const char *first_dec, const char *second_dec,
    double observe_width, double first_width, double second_width,
    codeint observe_phase, codeint first_phase, codeint second_phase, double before, double after);
HOST("rt") void psg_rt(int op, codeint left, codeint right, codeint destination);
HOST("rt_init") void psg_rt_init(double value, codeint variable);
HOST("rt_force_init") void psg_rt_force_init(double value, codeint variable);
HOST("gradient_level") void psg_gradient_level(int axis, double amplitude);
HOST("gradient") void psg_gradient(double amplitude, double duration);
HOST("pulse") void psg_pulse(int channel, const char *shape, double width, codeint phase,
                             double before, double after);
HOST("abort") void psg_abort(const char *message);

double d1, d2, d3, d4, pw, p1, rof1, rof2, alfa, at;
double nt, np, sw, sw1, tpwr, dpwr, dpwr2, sfrq, dfrq, dfrq2, tof, dof, dof2;
double satdly, satfrq, satpwr, ni;
int phase1, d2_index, NUMch;
unsigned int ix;
static int next_table, next_variable;
char dm[MAXSTR], dmm[MAXSTR], dm2[MAXSTR], dmm2[MAXSTR], satmode[MAXSTR];

double getval(const char *name) { return psg_number(name, 1); }
double getvalnwarn(const char *name) { return psg_number(name, 0); }
void getstrnwarn(const char *name, char *result) { psg_text(name, result); }
int var_active(const char *name, int tree) { return psg_parameter_active(name, tree); }
int S_getarray(const char *name, double *values, int bytes)
{
    return psg_parameter_array(name, values, bytes);
}
void getstr(const char *name, char *result) { psg_text(name, result); }

int getflag(const char *name)
{
    char value[MAXSTR];
    getstr(name, value);
    return value[0] == 'y' || value[0] == 'Y';
}

void settable(codeint table, int count, const int *values) { psg_table(table, count, values); }
int loadtable(const char *name) { return psg_load_table(name); }

void settablenumber(int table)
{
    if (table < 0 || table > t60 - t1)
        psg_abort("Solidspack table number must be between 0 and 59");
    next_table = t1 + table;
}

codeint settablename(int count, int *values)
{
    if (next_table < t1)
        psg_abort("Set a Solidspack table number before allocating another table");
    settable(next_table, count, values);
    return next_table--;
}

void setvvarnumber(int variable)
{
    if (variable < 1 || variable > v42 - v1 + 1)
        psg_abort("Solidspack real-time variable must be between 1 and 42");
    next_variable = v1 + variable - 1;
}

codeint setvvarname(void)
{
    if (next_variable < v1)
        psg_abort("Set a Solidspack real-time variable number before allocating another variable");
    assign(zero, next_variable);
    return next_variable--;
}

static double wrapped_phase(double phase, double cycle)
{
    if (!__builtin_isfinite(phase) || !__builtin_isfinite(cycle) || cycle <= 0.0)
        psg_abort("Invalid Solidspack phase or cycle");
    double turns = __builtin_floor(phase / cycle);
    double value = phase - turns * cycle;
    if (value < 0.0)
        value += cycle;
    return value >= cycle ? 0.0 : value;
}

static int phase_steps(double value, double resolution, double rounding)
{
    double steps = value / resolution + rounding;
    if (!__builtin_isfinite(steps) || resolution <= 0.0 ||
        steps < -2147483648.0 || steps > 2147483647.0)
        psg_abort("Invalid Solidspack rounding resolution or step count");
    return (int)steps;
}

codeint initphase(double phase, double step)
{
    int value = phase_steps(wrapped_phase(phase, 360.0), step, 0.1);
    codeint variable = setvvarname();
    initval((double)value, variable);
    return variable;
}

double roundoff(double value, double resolution)
{
    return phase_steps(value, resolution, 0.5 + 1e-14) * resolution;
}

double roundphase(double value, double resolution)
{
    return roundoff(wrapped_phase(value, 360.0), resolution);
}

double roundphaseinc(double value, double resolution)
{
    return roundoff(value, resolution);
}

double roundcycle(double value, double resolution, double cycle)
{
    return roundoff(wrapped_phase(value, cycle), resolution);
}

double roundamp(double value, double resolution)
{
    if (value < 0.0) value = 0.0;
    if (value > 1023.0) value = 1023.0;
    return roundoff(value, resolution);
}

void tsadd(codeint table, int value, int modulus) { psg_table_math(30, table, value, modulus, 0); }
void tssub(codeint table, int value, int modulus) { psg_table_math(31, table, value, modulus, 0); }
void tsmult(codeint table, int value, int modulus) { psg_table_math(32, table, value, modulus, 0); }
void tsdiv(codeint table, int value, int modulus) { psg_table_math(33, table, value, modulus, 0); }
void ttadd(codeint table, codeint value, int modulus) { psg_table_math(30, table, value, modulus, 1); }
void ttsub(codeint table, codeint value, int modulus) { psg_table_math(31, table, value, modulus, 1); }
void ttmult(codeint table, codeint value, int modulus) { psg_table_math(32, table, value, modulus, 1); }
void ttdiv(codeint table, codeint value, int modulus) { psg_table_math(33, table, value, modulus, 1); }
void getelem(codeint table, codeint index, codeint destination)
{
    psg_table_element(0, table, index, destination);
}
void putelem(codeint table, codeint index, codeint value)
{
    psg_table_element(1, table, index, value);
}
void getTabSkip(codeint table, codeint index, codeint destination)
{
    psg_table_element(2, table, index, destination);
}
void setreceiver(codeint table) { getelem(table, ctss, oph); }
void assign(codeint source, codeint destination) { psg_rt(20, source, 0, destination); }
void add(codeint left, codeint right, codeint destination) { psg_rt(30, left, right, destination); }
void sub(codeint left, codeint right, codeint destination) { psg_rt(31, left, right, destination); }
void mod2(codeint source, codeint destination) { psg_rt(21, source, 0, destination); }
void mod4(codeint source, codeint destination) { psg_rt(22, source, 0, destination); }
void mult(codeint left, codeint right, codeint destination) { psg_rt(32, left, right, destination); }
void divn(codeint left, codeint right, codeint destination) { psg_rt(33, left, right, destination); }
void modn(codeint left, codeint right, codeint destination) { psg_rt(34, left, right, destination); }
void dbl(codeint source, codeint destination) { psg_rt(24, source, 0, destination); }
void hlv(codeint source, codeint destination) { psg_rt(23, source, 0, destination); }
void incr(codeint variable) { psg_rt(2, variable, 0, variable); }
void decr(codeint variable) { psg_rt(3, variable, 0, variable); }
void initval(double value, codeint variable) { psg_rt_init(value, variable); }
void F_initval(double value, codeint variable) { psg_rt_force_init(value, variable); }
int loop(codeint count, codeint counter) { return psg_loop_begin(count, counter); }
void endloop(codeint counter) { psg_loop_end(counter); }
int rlloop(int repetitions, codeint count, codeint counter)
{
    initval(repetitions, count);
    return psg_loop_begin(count, counter);
}
void rlendloop(codeint counter) { psg_loop_end(counter); }
void starthardloop(codeint count) { psg_loop_begin(count, 94); }
void endhardloop(void) { psg_loop_end(94); }
void ifzero(codeint register_index) { psg_branch(0, register_index); }
void ifmod2zero(codeint register_index) { psg_branch(1, register_index); }
void elsenz(codeint register_index) { psg_branch(2, register_index); }
void endif(codeint register_index) { psg_branch(3, register_index); }
void txphase(codeint phase) { psg_set_phase(0, phase, 0); }
void decphase(codeint phase) { psg_set_phase(1, phase, 0); }
void dec2phase(codeint phase) { psg_set_phase(2, phase, 0); }
void obsstepsize(double step) { psg_phase_step(0, step); }
void decstepsize(double step) { psg_phase_step(1, step); }
void dec2stepsize(double step) { psg_phase_step(2, step); }
void xmtrphase(codeint phase) { psg_set_phase(0, phase, 1); }
void dcplrphase(codeint phase) { psg_set_phase(1, phase, 1); }
void dcplr2phase(codeint phase) { psg_set_phase(2, phase, 1); }
void rotorsync(codeint count) { psg_rotor_sync(count); }
void xgate(double count) { psg_xgate(count); }
void vdelay(int units, codeint variable) { psg_vdelay(units, variable); }
void obsprgon(const char *name, double width90, double resolution)
{
    psg_program_start(0, name, width90, resolution);
}
void spinlock(const char *name, double width90, double resolution, codeint phase, int cycles)
{
    psg_spinlock(0, name, width90, resolution, phase, cycles);
}
void decspinlock(const char *name, double width90, double resolution, codeint phase, int cycles)
{
    psg_spinlock(1, name, width90, resolution, phase, cycles);
}
size_t strlen(const char *text)
{
    size_t length = 0;
    while (text[length])
        ++length;
    return length;
}

int isarry(char *parameter) { return psg_arrayed(parameter); }
void rcvrphase(codeint register_index) { psg_receiver_phase(register_index); }
void rcvrstepsize(double step) { psg_receiver_step(step); }

int strcmp(const char *first, const char *second)
{
    while (*first && *first == *second) {
        ++first;
        ++second;
    }
    return (unsigned char)*first - (unsigned char)*second;
}

char *strcpy(char *destination, const char *source)
{
    char *result = destination;
    while ((*destination++ = *source++) != 0) {}
    return result;
}

static int text_equal(const char *first, const char *second)
{
    return strcmp(first, second) == 0;
}

/* Solidspack uses uppercase channel letters and lowercase descriptions. */
static void contact_parameter(char name[MAXSTR], const char *prefix, const char *suffix, int channel)
{
    unsigned length = 0;
    for (const char *part = prefix; *part; ++part)
        name[length++] = *part;
    if (channel)
        name[length++] = suffix[channel - 1];
    name[length++] = channel ? suffix[0] + ('a' - 'A') : suffix[0];
    name[length++] = channel ? suffix[1] + ('a' - 'A') : suffix[1];
    for (const char *part = suffix + 2; *part; ++part)
        name[length++] = *part;
    name[length] = 0;
}

CP getcp(const char *name, double phase, double residual, int record, int calculate)
{
    CP contact = {0};
    char parameter[MAXSTR];
    unsigned length = 0;
    for (; length + 1 < sizeof(contact.seqName) && name[length]; ++length) {
        char value = name[length];
        int valid = length < 2 ? value >= 'A' && value <= 'Z' :
            (value >= 'a' && value <= 'z') || (value >= '0' && value <= '9');
        if (!valid)
            psg_abort("400-MR CP needs two channel letters followed by an optional lower-case suffix");
        contact.seqName[length] = value;
    }
    if (length < 2 || name[length])
        psg_abort("Invalid Solidspack CP parameter suffix");
    if (phase != 0.0 || residual != 0.0 || record < 0 || record > 63 || calculate != 1)
        psg_abort("400-MR CP requires zero initial phase and enabled waveform calculation");

#define NUMBER(member, prefix, channel) \
    contact_parameter(parameter, prefix, name, channel); contact.member = getval(parameter)
#define TEXT(member, prefix) \
    contact_parameter(parameter, prefix, name, 0); getstr(parameter, contact.member)
    TEXT(ch, "ch");
    TEXT(sh, "sh");
    TEXT(fr, "fr");
    TEXT(to, "to");
    NUMBER(a1, "a", 1);
    NUMBER(a2, "a", 2);
    NUMBER(d, "d", 0);
    NUMBER(b, "b", 0);
    NUMBER(t, "t", 0);
    NUMBER(of, "of", 0);
#undef TEXT
#undef NUMBER
    if (text_equal(contact.sh, "c")) {
        contact.b = 1e12;
        contact.d = 0.0;
    } else if (text_equal(contact.sh, "l")) {
        contact.b = 1e12;
    } else if (!text_equal(contact.sh, "t")) {
        psg_abort("400-MR CP shape must be c, l, or t");
    }
    if (!__builtin_isfinite(contact.t) || contact.t < 0.2e-6 || contact.t > 0.1)
        psg_abort("400-MR CP duration must be between 0.2 microseconds and 100 milliseconds");
    contact.t = roundoff(contact.t, 16 * 12.5e-9);
    contact.n = (int)(contact.t / 12.5e-9 + 0.5);
    contact.n90 = 16;
    return contact;
}

static int cp_channel(const char *channel)
{
    if (text_equal(channel, "obs")) return 0;
    if (text_equal(channel, "dec")) return 1;
    if (text_equal(channel, "dec2") && psg_transmitters() == 3) return 2;
    psg_abort("400-MR CP requires obs, dec or a validated dec2");
    return 0;
}

void _cp_(CP contact, codeint from_phase, codeint to_phase)
{
    if (contact.preset1 || contact.preset2 || contact.preset3)
        psg_abort("400-MR CP needs the standard transmitter gate presets");
    int from = cp_channel(contact.fr);
    int to = cp_channel(contact.to);
    if ((from == 0) == (to == 0))
        psg_abort("400-MR CP requires obs and one decoupler");
    int ramp_from = text_equal(contact.ch, "fr");
    if (!ramp_from && !text_equal(contact.ch, "to"))
        psg_abort("400-MR CP ramp direction must be fr or to");
    int ramp = ramp_from ? from : to;
    int fixed = ramp_from ? to : from;
    double ramp_level = ramp_from ? contact.a1 : contact.a2;
    double fixed_level = ramp_from ? contact.a2 : contact.a1;
    int programmed = !text_equal(contact.sh, "c") || __builtin_fabs(contact.of) >= 1.0;

    psg_amplifier_blank(fixed, 0);
    psg_set_phase(fixed, ramp_from ? to_phase : from_phase, 0);
    psg_transmit_gate(fixed, 1);
    psg_amplifier_blank(ramp, 0);
    psg_set_phase(ramp, ramp_from ? from_phase : to_phase, 0);
    psg_transmit_gate(ramp, 1);
    psg_fine_power(ramp, ramp_level + __builtin_fabs(contact.d));
    psg_fine_power(fixed, fixed_level);
    psg_contact(ramp, fixed, contact.seqName, programmed, ramp_level, contact.d, contact.b, contact.of, contact.t);
    delay(contact.t);
    if (programmed)
        psg_program_stop(ramp);
    psg_transmit_gate(ramp, 0);
    psg_amplifier_blank(ramp, 0);
    psg_transmit_gate(fixed, 0);
    psg_amplifier_blank(fixed, 0);
}

static DSEQ_RF *solid_dseq_rf(DSEQ *sequence)
{
    if (text_equal(sequence->seq, "tppm")) return &sequence->t;
    if (text_equal(sequence->seq, "spinal")) return &sequence->s;
    if (text_equal(sequence->seq, "spinal2")) return &sequence->r;
    if (text_equal(sequence->seq, "waltz")) return &sequence->w;
    if (text_equal(sequence->seq, "paris")) return &sequence->p;
    abort_message("Unknown Solidspack decoupling sequence");
    return &sequence->t;
}

static void dseq_parameter(char *name, const char *prefix, const DSEQ *sequence, const char *mode)
{
    const char *parts[] = {prefix, sequence->suffix, mode};
    unsigned length = 0;
    for (unsigned i = 0; i < sizeof(parts) / sizeof(parts[0]); ++i) {
        for (const char *value = parts[i]; *value; ++value) {
            if (length + 1 >= MAXSTR) abort_message("Solidspack parameter name is too long");
            name[length++] = *value;
        }
    }
    name[length] = 0;
}

DSEQ getdseq(const char *suffix)
{
    DSEQ sequence = {0};
    unsigned i = 0;
    for (; suffix[i]; ++i) {
        if (i + 1 >= sizeof(sequence.suffix)) abort_message("Solidspack decoupling suffix is too long");
        sequence.suffix[i] = suffix[i];
    }
    if (i == 0) abort_message("Solidspack decoupling needs a parameter suffix");
    char name[MAXSTR];
    dseq_parameter(name, "", &sequence, "seq");
    getstr(name, sequence.seq);
    DSEQ_RF *rf = solid_dseq_rf(&sequence);
    dseq_parameter(name, "ch", &sequence, sequence.seq);
    getstr(name, rf->ch);
    dseq_parameter(name, "a", &sequence, sequence.seq);
    rf->a = getval(name);
    dseq_parameter(name, "pw", &sequence, sequence.seq);
    rf->pw = getval(name);
    dseq_parameter(name, "ph", &sequence, sequence.seq);
    rf->ph = getvalnwarn(name);
    dseq_parameter(name, "alp", &sequence, sequence.seq);
    rf->alp = getvalnwarn(name);
    return sequence;
}

static int dseq_channel(const char *name)
{
    if (text_equal(name, "obs")) return 0;
    if (text_equal(name, "dec")) return 1;
    if (text_equal(name, "dec2")) return 2;
    abort_message("400-MR Solidspack decoupling requires channel obs, dec, or dec2");
    return -1;
}

DSEQ adj_dseq(DSEQ sequence, double *before, double *after, int start, int stop)
{
    DSEQ_RF *rf = solid_dseq_rf(&sequence);
    if (start < 0 || start > 1 || stop < 0 || stop > 1 || rf->offstdelay != 0.0)
        abort_message("400-MR adj_dseq supports RF gate presets 0 and 1 with zero waveform offset delay");
    rf->preset1 = start;
    rf->preset2 = stop;
    // This console's programmed RF and fine power setup delays are zero.
    if (*before < 0.0)
        *before = 0.0;
    if (*after < 0.0)
        *after = 0.0;
    return sequence;
}

void _dseqon(DSEQ sequence)
{
    DSEQ_RF *rf = solid_dseq_rf(&sequence);
    if (rf->offstdelay != 0.0)
        abort_message("400-MR Solidspack decoupling requires zero waveform offset delay");
    if (rf->a != 0.0) {
        psg_solid_dseq_on(dseq_channel(rf->ch), sequence.suffix, sequence.seq,
                          rf->a, rf->pw, rf->ph, rf->alp, rf->preset1);
    }
}

void _dseqoff(DSEQ sequence)
{
    DSEQ_RF *rf = solid_dseq_rf(&sequence);
    if (rf->a != 0.0)
        psg_solid_dseq_off(dseq_channel(rf->ch), rf->preset2);
}

void obsprgoff(void) { psg_program_stop(0); }
void decprgon(const char *name, double width90, double resolution)
{
    psg_program_start(1, name, width90, resolution);
}
void decprgoff(void) { psg_program_stop(1); }
void dec2prgon(const char *name, double width90, double resolution)
{
    psg_program_start(2, name, width90, resolution);
}
void dec2prgoff(void) { psg_program_stop(2); }
void xmtron(void) { psg_transmit_gate(0, 1); }
void xmtroff(void) { psg_transmit_gate(0, 0); }
void decon(void) { psg_transmit_gate(1, 1); }
void decoff(void) { psg_transmit_gate(1, 0); }
void dec2on(void) { psg_transmit_gate(2, 1); }
void dec2off(void) { psg_transmit_gate(2, 0); }
void status(int block) { psg_status(block); }
void statusdelay(int block, double seconds) { status(block); delay(seconds); }
void rcvron(void) { psg_receiver_gate(1); }
void rcvroff(void) { psg_receiver_gate(0); }
void splineon(int line) { psg_spare_line(line, 1); }
void splineoff(int line) { psg_spare_line(line, 0); }
void startacq(double delay) { psg_startacq(delay); }
void acquire(double points, double dwell) { psg_acquire(points, dwell); }
void endacq(void) { psg_endacq(); }
void delay(double seconds) { psg_delay(seconds); }
void hsdelay(double seconds) { delay(seconds); }
void obspwrf(double amplitude) { psg_fine_power(0, amplitude); }
void decpwrf(double amplitude) { psg_fine_power(1, amplitude); }
void dec2pwrf(double amplitude) { psg_fine_power(2, amplitude); }
void vobspwrf(codeint amplitude) { psg_variable_fine_power(0, amplitude); }
void vdecpwrf(codeint amplitude) { psg_variable_fine_power(1, amplitude); }
/* The 400-MR keeps its factory increment when NVPSG sets these values. */
void vobspwrfstepsize(double step) { psg_variable_fine_step(0, step); }
void vdecpwrfstepsize(double step) { psg_variable_fine_step(1, step); }
void obspower(double power) { psg_coarse_power(0, power); }
void decpower(double power) { psg_coarse_power(1, power); }
void dec2power(double power) { psg_coarse_power(2, power); }
void obsoffset(double offset) { psg_carrier_offset(0, offset); }
void decoffset(double offset) { psg_carrier_offset(1, offset); }
void dec2offset(double offset) { psg_carrier_offset(2, offset); }
void _obsdoffset(double seconds, double offset) { psg_offset_delay(0, seconds, offset); }
void _decdoffset(double seconds, double offset) { psg_offset_delay(1, seconds, offset); }
void obsblank(void) { psg_amplifier_blank(0, 1); }
void obsunblank(void) { psg_amplifier_blank(0, 0); }
void decblank(void) { psg_amplifier_blank(1, 1); }
void decunblank(void) { psg_amplifier_blank(1, 0); }
void dec2blank(void) { psg_amplifier_blank(2, 1); }
void dec2unblank(void) { psg_amplifier_blank(2, 0); }
void dec3blank(void) { psg_amplifier_blank(3, 1); }
void dec3unblank(void) { psg_amplifier_blank(3, 0); }
void putCmd(const char *literal, ...)
{
    double value = 0.0;
    if (text_equal(literal, "d2acqret = %f\n") || text_equal(literal, "d2dwret = %f\n")) {
        va_list arguments;
        va_start(arguments, literal);
        value = va_arg(arguments, double);
        va_end(arguments);
    }
    psg_archive_command(literal, value);
}
void _blank34(void) { if (psg_transmitters() == 3) dec2blank(); }
void _unblank34(void) { if (psg_transmitters() == 3) dec2unblank(); }
void zgradpulse(double amplitude, double duration) { psg_gradient(amplitude, duration); }
void rgradient(char axis, double amplitude) { psg_gradient_level(axis, amplitude); }

void pulse(double width, codeint phase)
{
    rgpulse(width, phase, rof1, rof2);
}

void rgpulse(double width, codeint phase, double before, double after)
{
    psg_pulse(0, 0, width, phase, before, after);
}

void decrgpulse(double width, codeint phase, double before, double after)
{
    psg_pulse(1, 0, width, phase, before, after);
}

void dec2rgpulse(double width, codeint phase, double before, double after)
{
    psg_pulse(2, 0, width, phase, before, after);
}

void simpulse(double observe_width, double decoupler_width, codeint observe_phase,
              codeint decoupler_phase, double before, double after)
{
    psg_pulse_pair(0, 0, observe_width, decoupler_width, observe_phase,
                   decoupler_phase, before, after);
}

void simshaped_pulse(const char *observe, const char *decoupler,
                     double observe_width, double decoupler_width,
                     codeint observe_phase, codeint decoupler_phase,
                     double before, double after)
{
    psg_pulse_pair(observe, decoupler, observe_width, decoupler_width,
                   observe_phase, decoupler_phase, before, after);
}

void sim3pulse(double observe_width, double first_width, double second_width,
               codeint observe_phase, codeint first_phase, codeint second_phase,
               double before, double after)
{
    psg_pulse_triplet(observe_width, first_width, second_width,
                      observe_phase, first_phase, second_phase, before, after);
}

void sim3shaped_pulse(const char *observe, const char *first_dec, const char *second_dec,
                      double observe_width, double first_width, double second_width,
                      codeint observe_phase, codeint first_phase, codeint second_phase,
                      double before, double after)
{
    psg_shaped_triplet(observe, first_dec, second_dec, observe_width, first_width, second_width,
                       observe_phase, first_phase, second_phase, before, after);
}

void shaped_pulse(const char *name, double width, codeint phase,
                  double before, double after)
{
    psg_pulse(0, name, width, phase, before, after);
}

void decshaped_pulse(const char *name, double width, codeint phase,
                     double before, double after)
{
    psg_pulse(1, name, width, phase, before, after);
}

void dec2shaped_pulse(const char *name, double width, codeint phase,
                      double before, double after)
{
    psg_pulse(2, name, width, phase, before, after);
}

void abort_message(const char *message, ...)
{
    psg_abort(message);
}

DUTY init_dutycycle(void)
{
    return (DUTY){.duty = 105.0, .c1 = -1, .c2 = -1, .c3 = -1, .c4 = -1,
                  .c5 = -1, .c6 = -1, .c7 = -1, .c8 = -1};
}

DUTY update_dutycycle(DUTY duty)
{
    const int condition[] = {duty.c1, duty.c2, duty.c3, duty.c4,
                             duty.c5, duty.c6, duty.c7, duty.c8};
    const double interval[] = {duty.t1, duty.t2, duty.t3, duty.t4,
                               duty.t5, duty.t6, duty.t7, duty.t8};
    double total = duty.dutyon + duty.dutyoff;
    if (!__builtin_isfinite(total) || duty.dutyon < 0.0 || duty.dutyoff < 0.0)
        psg_abort("400-MR solids duty-cycle times must be finite and nonnegative");
    for (int i = 0; i < 8; ++i) {
        if (condition[i] < 0) continue;
        if (!__builtin_isfinite(interval[i]) || interval[i] < 0.0)
            psg_abort("400-MR solids duty-cycle intervals must be finite and nonnegative");
        total += interval[i];
        if (condition[i] > 0) duty.dutyon += interval[i];
    }
    if (!__builtin_isfinite(total)) psg_abort("400-MR solids duty-cycle total exceeds range");
    duty.duty = total == 0.0 ? 0.0 : 100.0 * duty.dutyon / total;
    return duty;
}

double abort_dutycycle(DUTY duty, double percent)
{
    if (!__builtin_isfinite(percent) || percent < 0.0 || percent > 100.0)
        psg_abort("400-MR solids duty-cycle limit must be between 0 and 100 percent");
    if (!__builtin_isfinite(duty.duty) || duty.duty < 0.0 || duty.duty > 100.0)
        psg_abort("400-MR solids duty cycle has not been determined");
    if (duty.duty > percent)
        psg_abort("400-MR solids duty cycle exceeds the limit set by the sequence");
    return duty.duty;
}

extern void pulsesequence(void);

void rustnmrj_sequence(void)
{
#define READ(name) name = psg_number(#name, 0)
    READ(d1); READ(d2); READ(d3); READ(d4); READ(pw); READ(p1);
    READ(rof1); READ(rof2); READ(alfa); READ(at);
    READ(nt); READ(np); READ(sw); READ(sw1);
    READ(tpwr); READ(dpwr); READ(dpwr2); READ(sfrq); READ(dfrq); READ(dfrq2);
    READ(tof); READ(dof); READ(dof2);
    READ(satdly); READ(satfrq); READ(satpwr); READ(ni);
#undef READ
    double phase = psg_number("phase", 0);
    double signed_phase = phase >= 0.0 ? phase + 0.005 : phase - 0.005;
    if (!(signed_phase > -2147483649.0 && signed_phase < 2147483648.0))
        psg_abort("400-MR phase is outside the signed PSG range");
    phase1 = (int)signed_phase;
    ix = (unsigned int)psg_element(0);
    d2_index = psg_element(1);
    NUMch = psg_transmitters();
    getstr("dm", dm);
    getstr("dmm", dmm);
    getstr("dm2", dm2);
    getstr("dmm2", dmm2);
    getstr("satmode", satmode);
    pulsesequence();
}

void fixname(char *name)
{
    char *dot = 0;
    char *end = name;
    for (; *end; end++) {
        if (*end == '.') dot = end;
    }
    if (!dot) return;
    int length = end - dot;
    if ((length == 3 && dot[1] == 'R' && dot[2] == 'F') ||
        (length == 4 && dot[1] == 'D' && dot[2] == 'E' && dot[3] == 'C') ||
        (length == 4 && dot[1] == 'G' && dot[2] == 'R' && dot[3] == 'D'))
        *dot = '\0';
}

static shape read_saved_shape(const char *name, int decoupling)
{
    shape result = {0};
    int index = 0;
    for (; name[index] && index < MAXSTR - 1; index++) result.name[index] = name[index];
    if (name[index]) abort_message("Pbox shape name exceeds MAXSTR");
    fixname(result.name);
    double values[7] = {0};
    result.ok = psg_pbox_header(result.name, decoupling, values);
    result.pw = values[0];
    result.pwr = values[1];
    result.pwrf = values[2];
    result.dres = values[3];
    result.dmf = values[4];
    result.dcyc = values[5];
    result.B1max = values[6];
    return result;
}

shape getRsh(const char *name) { return read_saved_shape(name, 0); }
shape getDsh(const char *name) { return read_saved_shape(name, 1); }

shape getRshape(const char *parameter)
{
    char name[MAXSTR];
    getstr(parameter, name);
    return getRsh(name);
}

shape getDshape(const char *parameter)
{
    char name[MAXSTR];
    getstr(parameter, name);
    return getDsh(name);
}

static void pbox_power(shape *waveform, int channel)
{
    if (!waveform->ok) abort_message("Pbox requires a calibrated waveform in shapelib");
    psg_coarse_power(channel, waveform->pwr);
    if (waveform->pwrf) psg_fine_power(channel, waveform->pwrf);
}

void pbox_pulse(shape *pulse, codeint phase, double before, double after)
{
    pbox_power(pulse, 0);
    shaped_pulse(pulse->name, pulse->pw, phase, before, after);
}

void pbox_decpulse(shape *pulse, codeint phase, double before, double after)
{
    pbox_power(pulse, 1);
    decshaped_pulse(pulse->name, pulse->pw, phase, before, after);
}

void pbox_simpulse(shape *observe, shape *decouple, codeint first, codeint second,
                   double before, double after)
{
    pbox_power(observe, 0);
    pbox_power(decouple, 1);
    simshaped_pulse(observe->name, decouple->name, observe->pw, decouple->pw,
                    first, second, before, after);
}

static void pbox_program(shape *waveform, int channel)
{
    pbox_power(waveform, channel);
    if (waveform->dmf <= 0.0) abort_message("Pbox decoupling needs positive dmf");
    psg_transmit_gate(channel, 1);
    psg_program_start(channel, waveform->name, 1.0 / waveform->dmf, waveform->dres);
}

void pbox_xmtron(shape *waveform) { pbox_program(waveform, 0); }
void pbox_decon(shape *waveform) { pbox_program(waveform, 1); }
void pbox_xmtroff(void) { obsprgoff(); xmtroff(); }
void pbox_decoff(void) { decoff(); decprgoff(); }

static void pbox_spin(shape *waveform, int channel, double duration, codeint phase)
{
    if (!waveform->ok || !(duration >= 0.0) || !(waveform->pw > 0.0))
        abort_message("Pbox spin lock needs valid calibration and duration");
    double cycles = 0.5 + duration / waveform->pw;
    if (cycles > 32768.0) abort_message("Pbox spin-lock cycle count exceeds 32768");
    if ((int)cycles == 0) return;
    pbox_power(waveform, channel);
    if (waveform->dmf <= 0.0) abort_message("Pbox spin lock needs positive dmf");
    psg_spinlock(channel, waveform->name, 1.0 / waveform->dmf, waveform->dres,
                 phase, (int)cycles);
}

void pbox_spinlock(shape *waveform, double duration, codeint phase)
{
    pbox_spin(waveform, 0, duration, phase);
}

void pbox_decspinlock(shape *waveform, double duration, codeint phase)
{
    pbox_spin(waveform, 1, duration, phase);
}

static int mpseq_channel(const MPSEQ *seq)
{
    if (!strcmp(seq->ch, "obs"))
        return 0;
    if (!strcmp(seq->ch, "dec"))
        return 1;
    psg_abort("400-MR multipulse playback needs obs or dec");
    return 0;
}

static const char *mpseq_waveform(const MPSEQ *seq, char *name)
{
    if (!seq->plain)
        return seq->seqName;
    strcpy(name, seq->seqName);
    strcpy(name + strlen(name), ".plain");
    return name;
}

MPSEQ update_mpseq(MPSEQ seq, int supercycle, double phase, double remainder, int record)
{
    if (record < 0 || record > 255)
        psg_abort("400-MR multipulse record index is outside 0–255");
    double info[3];
    char waveform[24];
    psg_coherent_train_info(mpseq_waveform(&seq, waveform), seq.nelem, supercycle,
                            phase, remainder, info);
    seq.t = info[0];
    seq.telem = seq.nelem > 0 ? seq.t / seq.nelem : 0.0;
    seq.phAccum = info[1];
    seq.phInt = 0.0;
    seq.iSuper = supercycle + seq.nelem % (int)info[2];
    seq.initial_supercycle = supercycle;
    seq.initial_phase = phase;
    seq.initial_remainder = remainder;
    seq.nRec = record;
    seq.calc = 1;
    return seq;
}

static MPSEQ read_mpseq(const char *name, const char *suffix, int supercycle, double phase,
                         double remainder, int record, int calculate, int plain)
{
    int length = (int)strlen(suffix);
    if (strlen(name) != (unsigned)(length + 1) ||
        (name[length] != 'H' && name[length] != 'X') ||
        (calculate != 0 && calculate != 1) || record < 0 || record > 255)
        psg_abort("Invalid 400-MR multipulse waveform name or generation arguments");
    for (int i = 0; i < length; ++i) {
        if (name[i] != suffix[i])
            psg_abort("400-MR multipulse name does not match its generator");
    }

    char repeats[10] = "nH", amplitude[10] = "aH", channel[10] = "chH";
    repeats[1] = amplitude[1] = channel[2] = name[length];
    strcpy(repeats + 2, suffix);
    strcpy(amplitude + 2, suffix);
    strcpy(channel + 3, suffix);

    if (!strcmp(suffix, "c6") || !strcmp(suffix, "c7") || !strcmp(suffix, "spc5"))
        repeats[0] = 'q';
    double count = !strcmp(suffix, "lg") || !strcmp(suffix, "pul") ? 1.0 : getval(repeats);
    if (!(count >= 0.0 && count <= 8192.0) || count != (int)count)
        psg_abort("400-MR multipulse waveform needs an integral repeat count");
    MPSEQ seq = {0};
    strcpy(seq.seqName, name);
    seq.nelem = (int)count;
    seq.plain = plain;
    seq.n90 = !strcmp(suffix, "sam") ? 8 : 16;
    seq.a = getval(amplitude);
    seq.nRec = record;
    seq.phAccum = phase;
    seq.phInt = remainder;
    seq.iSuper = supercycle;

    char selected[MAXSTR];
    getstr(channel, selected);
    if (strcmp(selected, "obs") && strcmp(selected, "dec"))
        psg_abort("400-MR multipulse waveform requires a saved obs or dec channel");
    strcpy(seq.ch, selected);
    if (calculate)
        return update_mpseq(seq, supercycle, phase, remainder, record);
    return seq;
}

MPSEQ getlg(const char *name, int supercycle, double phase, double remainder,
            int record, int calculate)
{
    return read_mpseq(name, "lg", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getpul(const char *name, int supercycle, double phase, double remainder,
             int record, int calculate)
{
    return read_mpseq(name, "pul", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getpostc6(const char *name, int supercycle, double phase, double remainder,
                int record, int calculate)
{
    return read_mpseq(name, "c6", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getpostc7(const char *name, int supercycle, double phase, double remainder,
                int record, int calculate)
{
    return read_mpseq(name, "c7", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getspc5(const char *name, int supercycle, double phase, double remainder,
              int record, int calculate)
{
    return read_mpseq(name, "spc5", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getfslg(const char *name, int supercycle, double phase, double remainder,
             int record, int calculate)
{
    return read_mpseq(name, "fslg", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getpmlg(const char *name, int supercycle, double phase, double remainder,
              int record, int calculate)
{
    return read_mpseq(name, "pmlg", supercycle, phase, remainder, record, calculate, 1);
}

MPSEQ getdumbo(const char *name, int supercycle, double phase, double remainder,
               int record, int calculate)
{
    return read_mpseq(name, "dumbo", supercycle, phase, remainder, record, calculate, 1);
}

MPSEQ getpmlgxmx(const char *name, int supercycle, double phase, double remainder,
                 int record, int calculate)
{
    return read_mpseq(name, "pmlg", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getdumboxmx(const char *name, int supercycle, double phase, double remainder,
                 int record, int calculate)
{
    return read_mpseq(name, "dumbo", supercycle, phase, remainder, record, calculate, 0);
}

MPSEQ getsamn(const char *name, int supercycle, double phase, double remainder,
             int record, int calculate)
{
    return read_mpseq(name, "sam", supercycle, phase, remainder, record, calculate, 0);
}

void _mpseqon(MPSEQ seq, codeint phase)
{
    int channel = mpseq_channel(&seq);
    if (channel == 0) {
        obsunblank();
        txphase(phase);
        xmtron();
        obspwrf(seq.a);
    } else {
        decunblank();
        decphase(phase);
        decon();
        decpwrf(seq.a);
    }
    if (seq.homonuclear)
        psg_homonuclear_start(channel, seq.homonuclear, seq.nRec);
    else if (!seq.calc)
        psg_abort("400-MR multipulse waveform must be calculated before playback");
    else if (seq.t > 0.0) {
        char waveform[24];
        psg_coherent_train_start(channel, mpseq_waveform(&seq, waveform), seq.nRec, seq.nelem,
                                 seq.initial_supercycle, seq.initial_phase, seq.initial_remainder);
    }
}

void _mpseqoff(MPSEQ seq)
{
    int channel = mpseq_channel(&seq);
    if (seq.t > 0.0 || seq.homonuclear)
        psg_program_stop(channel);
    if (channel == 0) {
        xmtroff();
        obsunblank();
    } else {
        decoff();
        decunblank();
    }
}

static void shape_parameter(char *target, const char *prefix, const char *name)
{
    strcpy(target, prefix);
    int write_at = (int)strlen(prefix);
    for (int i = 0; name[i]; ++i) {
        if (name[i] >= 'A' && name[i] <= 'Z')
            target[write_at++] = name[i];
    }
    for (int i = 0; name[i]; ++i) {
        char ch = name[i];
        if ((ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9'))
            target[write_at++] = ch;
        else if (ch < 'A' || ch > 'Z')
            psg_abort("Invalid 400-MR Solidspack pulse name");
    }
    target[write_at] = '\0';
}

SHAPE update_shape(SHAPE pulse, double phase, double remainder, int record)
{
    if (!pulse.pars.constant_amplitude || pulse.pars.nelem != 1 ||
        pulse.pars.n90 != 16 || record < 0 || record > 255)
        psg_abort("400-MR update_shape requires a constant-amplitude getpulse waveform");
    pulse.pars.initial_phase = phase;
    pulse.pars.initial_remainder = remainder;
    pulse.pars.t = roundoff(pulse.pars.t, 16.0 * 12.5e-9);
    pulse.pars.phAccum = psg_offset_pulse_phase(pulse.pars.t, pulse.pars.of, phase, remainder);
    pulse.pars.phInt = 0.0;
    pulse.pars.nRec = record;
    pulse.pars.calc = 1;
    return pulse;
}

SHAPE getpulse(const char *name, double phase, double remainder, int record, int calculate)
{
    if (strlen(name) < 2 || strlen(name) >= MAXSTR || record < 0 || record > 255 ||
        (calculate != 0 && calculate != 1))
        psg_abort("Invalid 400-MR getpulse name or generation arguments");
    SHAPE pulse = {0};
    strcpy(pulse.pars.seqName, name);
    pulse.pars.n90 = 16;
    pulse.pars.nelem = 1;
    pulse.pars.nRec = record;
    pulse.pars.constant_amplitude = 1;
    pulse.pars.phAccum = phase;
    pulse.pars.phInt = remainder;

    char parameter[MAXSTR + 2], channel[MAXSTR];
    shape_parameter(parameter, "ch", name);
    getstr(parameter, channel);
    if (strcmp(channel, "obs") && strcmp(channel, "dec"))
        psg_abort("400-MR getpulse needs a saved obs or dec channel");
    strcpy(pulse.pars.ch, channel);
    shape_parameter(parameter, "pw", name);
    pulse.pars.t = roundoff(getval(parameter), 16.0 * 12.5e-9);
    shape_parameter(parameter, "a", name);
    pulse.pars.a = getval(parameter);
    shape_parameter(parameter, "of", name);
    pulse.pars.of = getval(parameter);
    if (calculate)
        return update_shape(pulse, phase, remainder, record);
    return pulse;
}

static SHAPE read_sweep(const char *name, double phase, double remainder,
                        int record, int calculate, const char *suffix)
{
    if (phase != 0.0 || remainder != 0.0 || record || calculate != 1)
        psg_abort("400-MR frequency sweeps need default generation arguments");

    char channel[9] = "chX";
    char width[9] = "pwX";
    char amplitude[9] = "aX";
    char offset[9] = "ofX";
    char start[9] = "of1X";
    char end[9] = "of2X";
    strcpy(channel + 3, suffix);
    strcpy(width + 3, suffix);
    strcpy(amplitude + 2, suffix);
    strcpy(offset + 3, suffix);
    strcpy(start + 4, suffix);
    strcpy(end + 4, suffix);

    SHAPE sweep = {0};
    strcpy(sweep.pars.seqName, name);
    char selected[MAXSTR];
    getstr(channel, selected);
    if (strcmp(selected, "obs") && strcmp(selected, "dec"))
        psg_abort("400-MR frequency sweeps need a saved obs or dec channel");
    strcpy(sweep.pars.ch, selected);
    sweep.pars.n90 = 16;
    sweep.pars.nelem = 1;
    double duration = getval(width);
    if (!(duration >= 0.2e-6 && duration <= 0.05))
        psg_abort("400-MR frequency sweep width is outside 0.2 microseconds–50 milliseconds");
    sweep.pars.t = roundoff(duration, 16.0 * 12.5e-9);
    sweep.pars.a = getval(amplitude);
    sweep.pars.of = getval(offset);
    sweep.pars.dp[0] = getval(start);
    sweep.pars.dp[1] = (getval(end) - sweep.pars.dp[0]) / sweep.pars.t;
    return sweep;
}

SHAPE getdfspulse(const char *name, double phase, double remainder, int record, int calculate)
{
    if (!strcmp(name, "dfsX"))
        return read_sweep(name, phase, remainder, record, calculate, "dfs");
    if (!strcmp(name, "dfspX"))
        return read_sweep(name, phase, remainder, record, calculate, "dfsp");
    psg_abort("400-MR getdfspulse needs dfsX or dfspX");
    return (SHAPE){0};
}

SHAPE getsfspulse(const char *name, double phase, double remainder, int record, int calculate)
{
    if (strcmp(name, "sfsX"))
        psg_abort("400-MR getsfspulse needs sfsX");
    return read_sweep(name, phase, remainder, record, calculate, "sfs");
}

void _shape(SHAPE sweep, codeint phase)
{
    if (sweep.pars.preset1 || sweep.pars.preset2)
        psg_abort("400-MR shape playback needs default gating presets");
    if (sweep.pars.constant_amplitude && (!sweep.pars.calc || sweep.pars.nelem != 1 ||
                                          sweep.pars.n90 != 16))
        psg_abort("400-MR getpulse needs a calculated waveform before playback");

    int channel;
    if (!strcmp(sweep.pars.ch, "obs")) {
        channel = 0;
        obsunblank();
        txphase(phase);
        xmtron();
        obspwrf(sweep.pars.a);
    } else if (!strcmp(sweep.pars.ch, "dec")) {
        channel = 1;
        decunblank();
        decphase(phase);
        decon();
        decpwrf(sweep.pars.a);
    } else {
        psg_abort("400-MR frequency sweeps need obs or dec");
        return;
    }
    if (sweep.pars.constant_amplitude)
        psg_offset_pulse_start(channel, sweep.pars.seqName, sweep.pars.nRec, sweep.pars.t,
                              sweep.pars.of, sweep.pars.initial_phase, sweep.pars.initial_remainder);
    else
        psg_sweep_start(channel, sweep.pars.seqName);
    delay(sweep.pars.t);
    psg_program_stop(channel);
    if (channel == 0) {
        xmtroff();
        obsunblank();
    } else {
        decoff();
        decunblank();
    }
}

MPDEC getmpdec(const char *name, int supercycle, double accumulated_phase,
             double remainder, int record, int calculate)
{
    int index = !strcmp(name, "hdec1H") ? 1 : !strcmp(name, "hdec2H") ? 2 :
                !strcmp(name, "hdec3H") ? 3 : 0;
    if (!index || supercycle || accumulated_phase != 0.0 ||
        remainder != 0.0 || record < 0 || record > 255 || calculate != 1)
        psg_abort("400-MR getmpdec needs hdec1H, hdec2H or hdec3H with initial phase zero");

    MPDEC program = {0};
    strcpy(program.seqName, name);
    strcpy(program.mps.seqName, name);
    program.mps.homonuclear = index;
    program.mps.nRec = record;
    char digit = (char)('0' + index);
    char flag[] = "dmHhdec1", sequence[] = "seqHhdec1", channel[] = "chHhdec1";
    char amplitude[] = "aHhdec1", repeats[] = "nHhdec1";
    flag[7] = sequence[8] = channel[7] = amplitude[6] = repeats[6] = digit;
    char saved[MAXSTR];
    getstr(flag, saved);
    if (strcmp(saved, "y") && strcmp(saved, "n"))
        psg_abort("400-MR getmpdec needs its saved dm parameter set to y or n");
    strcpy(program.dm, saved);

    getstr(sequence, saved);
    if (strcmp(saved, "fslg") && strcmp(saved, "pmlg") && strcmp(saved, "sam") &&
        strcmp(saved, "tppm") && strcmp(saved, "spinal"))
        psg_abort("400-MR getmpdec supports FSLG, PMLG, SAM, TPPM, and SPINAL");
    strcpy(program.seq, saved);
    strcpy(program.mpsName, saved);
    strcpy(program.mpsName + strlen(saved), "H");

    getstr(channel, saved);
    if (strcmp(saved, "obs") && strcmp(saved, "dec"))
        psg_abort("400-MR getmpdec needs an obs or dec channel");
    strcpy(program.mps.ch, saved);
    program.mps.a = getval(amplitude);
    program.mps.n90 = !strcmp(program.seq, "sam") ? 8 : 16;
    if (!strcmp(program.seq, "spinal") || !strcmp(program.seq, "tppm"))
        repeats[0] = 'q';
    double count = getval(repeats);
    if (!(count >= 1.0 && count <= 8192.0) || count != (int)count)
        psg_abort("400-MR getmpdec requires a bounded whole repeat count");
    program.mps.nelem = (int)count;
    program.mps.t = psg_homonuclear_duration(index);
    program.mps.telem = program.mps.t / count;
    return program;
}

typedef struct {
    MPDEC program;
    codeint phase;
    double short_width;
} IneptDecoupling;

static void transfer_parameter(char *value, const char *prefix, const char *sequence, int channel)
{
    size_t suffix_length = strlen(sequence) - 2;
    const char *pair = sequence + suffix_length;
    strcpy(value, prefix);
    size_t position = strlen(prefix);
    if (channel == 0) {
        value[position++] = pair[0];
        value[position++] = pair[1];
    } else {
        value[position++] = pair[channel - 1];
        value[position++] = pair[0] + ('a' - 'A');
        value[position++] = pair[1] + ('a' - 'A');
    }
    strcpy(value + position, sequence);
    value[position + suffix_length] = '\0';
}

static double transfer_number(const char *prefix, const char *name, int channel)
{
    char parameter[20];
    transfer_parameter(parameter, prefix, name, channel);
    return getval(parameter);
}

static GP transfer_channels(const char *name)
{
    GP gp = {0};
    strcpy(gp.seqName, name);
    char parameter[20], value[MAXSTR];
    transfer_parameter(parameter, "ch1", name, 0);
    getstr(parameter, value);
    if (strcmp(value, "obs") && strcmp(value, "dec"))
        psg_abort("400-MR transfer source channel must be obs or dec");
    strcpy(gp.ch1, value);
    transfer_parameter(parameter, "ch2", name, 0);
    getstr(parameter, value);
    if (strcmp(value, "obs") && strcmp(value, "dec"))
        psg_abort("400-MR transfer destination channel must be obs or dec");
    strcpy(gp.ch2, value);
    return gp;
}

GP getinept(const char *name)
{
    if (strcmp(name, "ineptXH") && strcmp(name, "ineptHX"))
        psg_abort("400-MR getinept supports the two-channel ineptXH and ineptHX modules");
    GP gp = transfer_channels(name);
    gp.a1 = transfer_number("a", name, 1);
    gp.a2 = transfer_number("a", name, 2);
    gp.pw1 = transfer_number("pw1", name, 1);
    gp.pw2 = transfer_number("pw1", name, 2);
    gp.pw3 = transfer_number("pw2", name, 1);
    gp.pw4 = transfer_number("pw2", name, 2);
    double half_first = (gp.pw1 > gp.pw2 ? gp.pw1 : gp.pw2) / 2.0;
    double half_second = (gp.pw3 > gp.pw4 ? gp.pw3 : gp.pw4) / 2.0;
    gp.t1 = transfer_number("t1", name, 0) - half_first;
    gp.t2 = gp.t1 - half_first - half_second;
    gp.t3 = transfer_number("t2", name, 0) - half_first - half_second;
    gp.t4 = gp.t3 - half_first;
    return gp;
}

static int transfer_channel(const char *name)
{
    if (!strcmp(name, "obs"))
        return 0;
    if (!strcmp(name, "dec"))
        return 1;
    psg_abort("400-MR transfer channel must be obs or dec");
    return 0;
}

static void transfer_phase(int channel, codeint phase)
{
    if (channel == 0)
        txphase(phase);
    else
        decphase(phase);
}

static void transfer_power(int channel, double power)
{
    if (channel == 0)
        obspwrf(power);
    else
        decpwrf(power);
}

static void transfer_unblank(int channel)
{
    if (channel == 0)
        obsunblank();
    else
        decunblank();
}

static void inept_gate(int channel, int on)
{
    psg_transmit_gate(channel, on);
}

static void transfer_prepare(GP gp, int source, int target)
{
    transfer_power(source, gp.a1);
    transfer_power(target, gp.a2);
    transfer_unblank(source);
    transfer_unblank(target);
}

static void inept_magic(const MPSEQ *train, double width, codeint phase)
{
    int channel = mpseq_channel(train);
    transfer_power(channel, train->a);
    if (channel == 0)
        rgpulse(width, phase, 0.0, 0.0);
    else
        decrgpulse(width, phase, 0.0, 0.0);
    transfer_unblank(channel);
}

static void inept_wait(GP gp, int source, int target, double time, const IneptDecoupling *window)
{
    if (window && !strcmp(window->program.dm, "y")) {
        if (window->short_width > 0.0)
            inept_magic(&window->program.mps, window->short_width, three);
        time -= window->program.t;
        _mpseqon(window->program.mps, window->phase);
        delay(window->program.t);
        _mpseqoff(window->program.mps);
        if (window->short_width > 0.0)
            inept_magic(&window->program.mps, window->short_width, one);
        transfer_prepare(gp, source, target);
    }
    delay(time);
}

static void inept_pair(int source, int target, double first, double second,
                       codeint first_phase, codeint second_phase)
{
    if (!(first >= 0.05e-6 && first <= 100e-6 && second >= 0.05e-6 && second <= 100e-6))
        psg_abort("400-MR INEPT pulse widths must be 0.05–100 microseconds");
    int primary = first > second ? source : target;
    int secondary = 1 - primary;
    double overlap = first > second ? second : first;
    double padding = ((first > second ? first : second) - overlap) / 2.0;
    transfer_unblank(primary);
    transfer_unblank(secondary);
    transfer_phase(primary, first_phase);
    transfer_phase(secondary, second_phase);
    inept_gate(primary, 1);
    delay(padding);
    inept_gate(secondary, 1);
    delay(overlap);
    inept_gate(secondary, 0);
    delay(padding);
    inept_gate(primary, 0);
}

static void inept_transfer(GP gp, const codeint phases[6], int refocused,
                          const IneptDecoupling *first, const IneptDecoupling *second)
{
    int source = transfer_channel(gp.ch1);
    int target = transfer_channel(gp.ch2);
    if (source == target)
        psg_abort("400-MR INEPT requires independent RF channels");

    transfer_phase(source, phases[0]);
    transfer_phase(target, phases[1]);
    transfer_prepare(gp, source, target);
    inept_wait(gp, source, target, gp.t1, first);
    inept_pair(source, target, gp.pw1, gp.pw2, phases[0], phases[1]);
    transfer_phase(source, phases[2]);
    transfer_phase(target, phases[3]);
    inept_wait(gp, source, target, gp.t2, first);
    inept_pair(source, target, gp.pw3, gp.pw4, phases[2], phases[3]);
    if (refocused) {
        transfer_phase(source, phases[4]);
        transfer_phase(target, phases[5]);
        inept_wait(gp, source, target, gp.t3, second);
        inept_pair(source, target, gp.pw1, gp.pw2, phases[4], phases[5]);
        inept_wait(gp, source, target, gp.t4, second);
    }
}

void _inept(GP gp, codeint ph1, codeint ph2, codeint ph3, codeint ph4)
{
    const codeint phases[] = {ph1, ph2, ph3, ph4, zero, zero};
    inept_transfer(gp, phases, 0, 0, 0);
}

void _ineptref(GP gp, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
               codeint ph5, codeint ph6)
{
    const codeint phases[] = {ph1, ph2, ph3, ph4, ph5, ph6};
    inept_transfer(gp, phases, 1, 0, 0);
}

void _ineptdec(GP gp, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
               MPDEC first, codeint dec_phase)
{
    _ineptdec2(gp, ph1, ph2, ph3, ph4, first, dec_phase, 0.0);
}

void _ineptrefdec(GP gp, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
                  codeint ph5, codeint ph6, MPDEC first, codeint first_phase,
                  MPDEC second, codeint second_phase)
{
    _ineptrefdec2(gp, ph1, ph2, ph3, ph4, ph5, ph6, first, first_phase,
                  second, second_phase, 0.0, 0.0);
}

void _ineptdec2(GP gp, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
                MPDEC first, codeint dec_phase, double short_width)
{
    const codeint phases[] = {ph1, ph2, ph3, ph4, zero, zero};
    const IneptDecoupling decoupling = {first, dec_phase, short_width};
    inept_transfer(gp, phases, 0, &decoupling, 0);
}

void _ineptrefdec2(GP gp, codeint ph1, codeint ph2, codeint ph3, codeint ph4,
                   codeint ph5, codeint ph6, MPDEC first, codeint first_phase,
                   MPDEC second, codeint second_phase, double first_short, double second_short)
{
    const codeint phases[] = {ph1, ph2, ph3, ph4, ph5, ph6};
    const IneptDecoupling first_window = {first, first_phase, first_short};
    const IneptDecoupling second_window = {second, second_phase, second_short};
    inept_transfer(gp, phases, 1, &first_window, &second_window);
}

GP gethmqc(const char *name)
{
    if (strcmp(name, "hmqcXH") && strcmp(name, "hmqcHX"))
        psg_abort("400-MR gethmqc supports the two-channel hmqcXH and hmqcHX modules");
    GP gp = transfer_channels(name);
    gp.a1 = transfer_number("a", name, 1);
    gp.a2 = transfer_number("a", name, 2);
    gp.pw1 = transfer_number("pw", name, 1);
    gp.pw2 = transfer_number("pw", name, 2);
    gp.t1 = transfer_number("t", name, 0) - gp.pw1 / 2.0;
    gp.t2 = getval("d2") / 2.0 - gp.pw1 / 2.0 - gp.pw2 / 2.0;
    if (gp.t2 < 0.0)
        gp.t2 = 0.0;
    return gp;
}

static void hmqc_pulse(int channel, double width, codeint phase)
{
    if (!(width >= 0.05e-6 && width <= 100e-6))
        psg_abort("400-MR HMQC pulse width must be 0.05–100 microseconds");
    transfer_unblank(channel);
    transfer_phase(channel, phase);
    psg_transmit_gate(channel, 1);
    delay(width);
    psg_transmit_gate(channel, 0);
}

void _hmqc(GP gp, codeint ph1, codeint ph2, codeint ph3)
{
    int source = transfer_channel(gp.ch1);
    int target = transfer_channel(gp.ch2);
    if (source == target)
        psg_abort("400-MR HMQC requires different source and destination channels");
    transfer_phase(source, ph1);
    transfer_phase(target, ph2);
    transfer_prepare(gp, source, target);
    delay(gp.t1);
    hmqc_pulse(target, gp.pw1, ph1);
    transfer_phase(target, ph3);
    delay(gp.t2);
    hmqc_pulse(source, gp.pw2, ph2);
    delay(gp.t2);
    hmqc_pulse(target, gp.pw1, ph3);
    delay(gp.t1);
}

WMPA getcpmg(const char *name)
{
    if (strcmp(name, "cpmgX"))
        psg_abort("400-MR getcpmg requires cpmgX");
    WMPA train = {0};
    strcpy(train.seqName, name);
    char channel[MAXSTR];
    getstr("chXcpmg", channel);
    if (strcmp(channel, "obs"))
        psg_abort("400-MR CPMG requires the calibrated observe channel");
    strcpy(train.ch, channel);
    train.a = getval("aXcpmg");
    train.pw = getval("pwXcpmg");
    train.r1 = getval("r1Xcpmg");
    train.r2 = getval("r2Xcpmg");
    train.r3 = getval("r3Xcpmg");
    train.tau = getval("tauXcpmg");
    train.t2 = getval("edXcpmg");
    double ad = getval("ad");
    double cycles = np / (train.tau * 2.0 * sw);
    if (!(cycles >= 1.0 && cycles < 32769.0) || !(train.pw >= 0.05e-6 && train.pw <= 100e-6))
        psg_abort("400-MR CPMG expects 1–32768 echoes with a bounded refocusing pulse");
    double first = train.tau / 2.0 + train.t2 - train.r1 - train.pw / 2.0;
    double repeated = train.tau - train.r1 - train.r2 - ad - train.r3 - train.pw;
    if (!(first >= 1e-6 && first <= 0.1 && repeated >= 1e-6 && repeated <= 0.1))
        psg_abort("400-MR CPMG tau leaves an invalid receiver window");
    const double adc = 2e-7;
    int first_adc = (int)((1.0 / adc) * first);
    int repeated_adc = (int)((1.0 / adc) * repeated);
    train.t1 = first - first_adc * adc;
    train.npa1 = 2.0 * first_adc;
    train.dtaua = train.tau - train.r1 - train.r2 - train.r3 - train.pw - repeated_adc * adc;
    train.npa = 2.0 * repeated_adc;
    train.vcycles = setvvarname();
    train.vcount = setvvarname();
    train.cycles = (int)cycles;
    initval(train.cycles - 1.0, train.vcycles);
    train.vphase = setvvarname();
    return train;
}

void _cpmg(WMPA train, codeint phase)
{
    if (strcmp(train.ch, "obs"))
        psg_abort("400-MR CPMG requires the calibrated observe channel");
    getelem(phase, ct, train.vphase);
    txphase(train.vphase);
    obspwrf(train.a);
    psg_adc_window(train.npa1, train.t1);
    if (train.cycles > 1.0) {
        loop(train.vcycles, train.vcount);
        rcvroff();
        obsunblank();
        txphase(train.vphase);
        delay(train.r1);
        xmtron();
        delay(train.pw);
        xmtroff();
        delay(train.r2);
        rcvron();
        delay(train.dtaua);
        psg_adc_window(train.npa, 0.0);
        endloop(train.vcount);
    }
}

static WMPA toss_train(const char *name, int five)
{
    if (strcmp(name, "tossX"))
        psg_abort("400-MR TOSS requires tossX");
    WMPA train = {0};
    strcpy(train.seqName, name);
    char channel[MAXSTR];
    getstr("chXtoss", channel);
    if (strcmp(channel, "obs") && strcmp(channel, "dec"))
        psg_abort("400-MR TOSS channel must be obs or dec");
    strcpy(train.ch, channel);
    train.a = getval("aXtoss");
    train.pw = getval("pwXtoss");
    double rate = getval("srate");
    if (!(rate >= 500.0) || !(train.pw >= 0.05e-6 && train.pw <= 100e-6))
        psg_abort("400-MR TOSS needs at least 500 Hz spinning and a bounded refocusing pulse");
    train.rtau = 1.0 / rate;
    train.apdelay = 0.5e-6;
    train.vphase = setvvarname();
    train.vstep = setvvarname();
    train.istep = setvvarname();
    initval(0.0, train.istep);
    if (five) {
        int quadrants[] = {0, 0, 0, 0, 0};
        int phase_a[11], phase_b[11];
        const double fine_steps = 65536.0;
        train.tstep = settablename(5, quadrants);
        for (int i = 0; i < 11; ++i) {
            phase_a[i] = (int)roundcycle(-5.0 * i * fine_steps / 11.0, 1.0, fine_steps);
            phase_b[i] = (int)roundcycle(-6.0 * i * fine_steps / 11.0, 1.0, fine_steps);
        }
        train.ta = settablename(11, phase_a);
        train.tb = settablename(11, phase_b);
    } else {
        int quadrants[] = {0, 1, 0, 1};
        train.tstep = settablename(4, quadrants);
    }
    return train;
}

WMPA gettoss4(const char *name) { return toss_train(name, 0); }
WMPA gettoss5(const char *name) { return toss_train(name, 1); }

static void toss_play(WMPA train, codeint phase, int five)
{
    const double four_delays[] = {0.1226, 0.0773, 0.2236, 1.0433};
    const double five_delays[] = {0.2029, 0.1229, 0.1742, 0.1742, 0.1229};
    const double *fractions = five ? five_delays : four_delays;
    int channel = transfer_channel(train.ch);
    getelem(phase, ct, train.vphase);
    transfer_power(channel, train.a);
    transfer_unblank(channel);
    for (int i = 0; i < (five ? 5 : 4); ++i) {
        getelem(train.tstep, train.istep, train.vstep);
        incr(train.istep);
        add(train.vphase, train.vstep, train.vstep);
        if (five) {
            codeint fine = i % 2 == 0 ? train.ta : train.tb;
            if (channel == 0)
                xmtrphase(fine);
            else
                dcplrphase(fine);
        }
        transfer_phase(channel, train.vstep);
        double gap = fractions[i] * train.rtau - train.pw;
        if (i == 0)
            gap = fractions[i] * train.rtau - train.pw / 2.0 - (five ? 0.0 : train.apdelay);
        delay(gap);
        psg_transmit_gate(channel, 1);
        delay(train.pw);
        psg_transmit_gate(channel, 0);
    }
    delay((five ? 0.2029 : 0.774) * train.rtau - train.pw / 2.0);
}

void _toss4(WMPA train, codeint phase) { toss_play(train, phase, 0); }
void _toss5(WMPA train, codeint phase) { toss_play(train, phase, 1); }

PBOXPULSE update_PBOXPULSE(PBOXPULSE pulse, int record)
{
    if (record < 0 || record > 255 || strcmp(pulse.wv, "rsnob") ||
        roundoff(pulse.st, 0.01) != 0.5 || pulse.fla != 180.0)
        psg_abort("400-MR Pbox generates calibrated r-SNOB refocusing pulses");
    shape_parameter(pulse.pattern, "", pulse.seqName);
    char *index = pulse.pattern + strlen(pulse.pattern);
    if (record >= 100)
        *index++ = '0' + record / 100;
    if (record >= 10)
        *index++ = '0' + (record / 10) % 10;
    *index++ = '0' + record % 10;
    strcpy(index, "_0");
    pulse.nRec = record;
    pulse.calc = 1;
    psg_define_pbox_shape(pulse.pattern, pulse.pw, pulse.of, pulse.ph);
    return pulse;
}

static int pbox_channel(const PBOXPULSE *pulse)
{
    if (!strcmp(pulse->ch, "dec2"))
        return 2;
    return transfer_channel(pulse->ch);
}

static double shape_number(const char *name, const char *prefix)
{
    char parameter[24];
    shape_parameter(parameter, prefix, name);
    return getval(parameter);
}

PBOXPULSE getpboxpulse(const char *name, int record, int calculate)
{
    if (strlen(name) < 2 || strlen(name) >= 13 || record < 0 || record > 255 ||
        (calculate != 0 && calculate != 1))
        psg_abort("Invalid 400-MR Pbox pulse name or generation arguments");
    PBOXPULSE pulse = {0};
    strcpy(pulse.seqName, name);
    pulse.nRec = record;
    char parameter[24], text[MAXSTR];
    shape_parameter(parameter, "ch", name);
    getstr(parameter, text);
    if (strcmp(text, "obs") && strcmp(text, "dec") && strcmp(text, "dec2"))
        psg_abort("400-MR Pbox pulse channel must be obs, dec or dec2");
    strcpy(pulse.ch, text);
    shape_parameter(parameter, "wv", name);
    getstr(parameter, text);
    if (strcmp(text, "rsnob"))
        psg_abort("400-MR getpboxpulse supports r-SNOB refocusing pulses");
    strcpy(pulse.wv, text);
    pulse.db = shape_number(name, "db");
    pulse.a = shape_number(name, "a");
    pulse.pw = shape_number(name, "pw");
    pulse.of = shape_number(name, "of");
    pulse.st = shape_number(name, "st");
    pulse.ph = shape_number(name, "ph");
    pulse.fla = 180.0;
    double rate = getval("srate");
    if (!(rate >= 500.0 && rate <= 80000.0) || !(pulse.pw >= 10e-6 && pulse.pw <= 0.05))
        psg_abort("400-MR Pbox spin rate or pulse duration is out of range");
    double rotor = roundoff(1.0 / rate, 12.5e-9);
    int turns = (int)((pulse.pw + 4.95e-6) / rotor);
    turns += turns % 2;
    double gap = 0.5 * (turns * rotor - pulse.pw - 5e-6);
    if (gap < 0.0)
        gap = 0.5 * ((turns + 2) * rotor - pulse.pw - 5e-6);
    pulse.t1 = gap > 2.5e-6 ? gap - 2.5e-6 : 0.0;
    pulse.t2 = gap + 2.5e-6;
    return calculate ? update_PBOXPULSE(pulse, record) : pulse;
}

static void pbox_play_one(PBOXPULSE pulse, int channel, codeint phase)
{
    if (!pulse.calc)
        psg_abort("Calculate the 400-MR Pbox waveform before playback");
    if (channel == 0)
        shaped_pulse(pulse.pattern, pulse.pw, phase, 0.0, 0.0);
    else
        decshaped_pulse(pulse.pattern, pulse.pw, phase, 0.0, 0.0);
}

void _pboxpulse(PBOXPULSE pulse, codeint phase)
{
    int channel = pbox_channel(&pulse);
    if (channel == 2)
        psg_abort("400-MR single Pbox playback requires a calibrated obs or dec channel");
    psg_amplifier_blank(channel, 1);
    psg_coarse_power(channel, pulse.db);
    transfer_power(channel, pulse.a);
    transfer_phase(channel, phase);
    delay(3.0e-6);
    transfer_unblank(channel);
    delay(pulse.t1);
    delay(2.0e-6);
    pbox_play_one(pulse, channel, phase);
    delay(pulse.t2);
    transfer_unblank(channel);
}

static void pbox_simultaneous(PBOXPULSE *pulses, const codeint *phases, int count)
{
    if (psg_transmitters() == 3)
        psg_abort("Custom three-transmitter Pbox playback requires a verified waveform path");
    int active[2] = {-1, -1};
    int used[3] = {0};
    int channels[3];
    for (int i = 0; i < count; ++i) {
        int channel = pbox_channel(&pulses[i]);
        if (used[channel]++)
            psg_abort("400-MR Pbox simultaneous waveforms require distinct channels");
        channels[i] = channel;
        if (channel < 2) {
            if (!pulses[i].calc)
                psg_abort("Calculate the 400-MR Pbox waveforms before playback");
            active[channel] = i;
            psg_amplifier_blank(channel, 1);
        }
    }
    for (int i = 0; i < count; ++i)
        if (channels[i] < 2)
            psg_coarse_power(channels[i], pulses[i].db);
    for (int i = 0; i < count; ++i)
        if (channels[i] < 2)
            transfer_power(channels[i], pulses[i].a);
    for (int i = 0; i < count; ++i)
        if (channels[i] < 2)
            transfer_phase(channels[i], phases[i]);
    delay(3.0e-6);
    for (int i = 0; i < count; ++i)
        if (channels[i] < 2)
            transfer_unblank(channels[i]);
    delay(pulses[0].t1);
    delay(2.0e-6);
    if (active[0] >= 0 && active[1] >= 0) {
        int obs = active[0], dec = active[1];
        simshaped_pulse(pulses[obs].pattern, pulses[dec].pattern, pulses[obs].pw,
                        pulses[dec].pw, phases[obs], phases[dec], 0.0, 0.0);
    } else {
        int channel = active[0] >= 0 ? 0 : 1;
        int index = active[channel];
        pbox_play_one(pulses[index], channel, phases[index]);
    }
    for (int i = 0; i < count; ++i)
        if (channels[i] < 2)
            transfer_unblank(channels[i]);
    delay(pulses[0].t2);
}

void _pboxsimpulse(PBOXPULSE first, PBOXPULSE second, codeint first_phase, codeint second_phase)
{
    PBOXPULSE pulses[] = {first, second};
    const codeint phases[] = {first_phase, second_phase};
    pbox_simultaneous(pulses, phases, 2);
}

void _pboxsim3pulse(PBOXPULSE first, PBOXPULSE second, PBOXPULSE third,
                    codeint first_phase, codeint second_phase, codeint third_phase)
{
    PBOXPULSE pulses[] = {first, second, third};
    const codeint phases[] = {first_phase, second_phase, third_phase};
    pbox_simultaneous(pulses, phases, 3);
}

WMPA getidref(const char *name)
{
    if (strcmp(name, "idrefX") && strcmp(name, "idrefH"))
        psg_abort("400-MR getidref supports idrefX and idrefH");
    WMPA pulse = {0};
    strcpy(pulse.seqName, name);
    char parameter[24], channel[MAXSTR];
    shape_parameter(parameter, "ch", name);
    getstr(parameter, channel);
    if (strcmp(channel, "obs") && strcmp(channel, "dec"))
        psg_abort("400-MR interrupted refocusing channel must be obs or dec");
    strcpy(pulse.ch, channel);
    pulse.a = shape_number(name, "a");
    pulse.pw = shape_number(name, "pw");
    pulse.t1 = shape_number(name, "t1");
    double rate = getval("srate");
    if (!(rate >= 500.0 && rate <= 80000.0) ||
        !(pulse.pw >= 0.05e-6 && pulse.pw <= 100e-6))
        psg_abort("400-MR interrupted refocusing spin rate or pulse width is out of range");
    pulse.rtau = 1.0 / rate;
    return pulse;
}

void _idref(WMPA pulse, DSEQ decoupling, codeint phase)
{
    if (strcmp(decoupling.seq, "tppm") && strcmp(decoupling.seq, "spinal"))
        psg_abort("400-MR interrupted refocusing supports TPPM and SPINAL");
    const DSEQ_RF *rf = solid_dseq_rf(&decoupling);
    int channel = transfer_channel(pulse.ch);
    if (channel == transfer_channel(rf->ch))
        psg_abort("400-MR interrupted refocusing and decoupling require different channels");
    double after = pulse.rtau - pulse.pw / 2.0;
    double before = after - pulse.t1;
    if (!(pulse.t1 >= 0.0 && before >= 0.05e-6))
        psg_abort("400-MR interrupted refocusing pulse and gap must fit in one rotor period");
    decoupling = adj_dseq(decoupling, &pulse.t1, &pulse.t1, 1, 1);
    transfer_phase(channel, phase);
    transfer_power(channel, pulse.a);
    transfer_unblank(channel);
    delay(before);
    _dseqoff(decoupling);
    delay(pulse.t1);
    _dseqon(decoupling);
    psg_transmit_gate(channel, 1);
    delay(pulse.pw);
    psg_transmit_gate(channel, 0);
    delay(after);
}


static WMPA window_parameters(const char *name, const char *expected, const char *width)
{
    if (strcmp(name, expected))
        psg_abort("400-MR windowed pulse train name must match its observe-channel generator");
    WMPA train = {0};
    strcpy(train.seqName, name);
    char key[24], channel[MAXSTR];
    shape_parameter(key, "ch", name);
    getstr(key, channel);
    if (strcmp(channel, "obs"))
        psg_abort("400-MR windowed pulse trains need the calibrated observe channel");
    strcpy(train.ch, channel);
    train.a = shape_number(name, "a");
    train.pw = shape_number(name, width);
    train.r1 = shape_number(name, "r1");
    train.r2 = shape_number(name, "r2");
    train.r3 = shape_number(name, "r3");
    train.tau = shape_number(name, "tau");
    train.npa = shape_number(name, "npa");
    return train;
}

static WMPA window_timing(const char *name, const char *expected, int periods,
                           int extra_pulses, int long_window)
{
    WMPA train = window_parameters(name, expected, "pw");
    train.dtau = train.tau - train.pw - train.r1 - train.r2;
    train.dtaua = train.dtau - train.r3 - train.npa * 1.0e-7;
    if (long_window)
        train.dtaua += train.tau;
    double cycle_time = (double)periods * train.tau + (double)extra_pulses * train.pw;
    double cycles = np / (cycle_time * 2.0 * sw);
    if (!(train.pw >= 0.05e-6 && train.pw <= 100e-6 &&
          train.dtau >= 0.0 && train.dtaua > 0.0 &&
          cycles >= 1.0 && cycles < 32769.0))
        psg_abort("400-MR windowed pulse trains need 1–32768 cycles with room for RF and receiver recovery");
    train.cycles = (int)cycles;
    return train;
}

static WMPA window_registers(WMPA train, int count, int *quadrants)
{
    train.vcycles = setvvarname();
    train.vcount = setvvarname();
    initval(train.cycles, train.vcycles);
    train.vphase = setvvarname();
    train.vstep = setvvarname();
    train.istep = setvvarname();
    initval(0.0, train.istep);
    train.tstep = settablename(count, quadrants);
    return train;
}

WMPA getmrev8(const char *name)
{
    int quadrants[] = {0, 3, 1, 2, 2, 3, 1, 0};
    WMPA train = window_timing(name, "mrev8X", 12, 0, 1);
    return window_registers(train, 8, quadrants);
}

WMPA getbr24(const char *name)
{
    int quadrants[] = {
        0, 1, 3, 2, 2, 1, 3, 0, 1, 0, 2, 3,
        3, 0, 1, 0, 2, 3, 3, 0, 2, 1, 2, 1
    };
    WMPA train = window_timing(name, "br24X", 36, 0, 1);
    return window_registers(train, 24, quadrants);
}

WMPA getxx(const char *name)
{
    int quadrants[] = {0, 0};
    WMPA train = window_timing(name, "xxX", 2, 0, 0);
    return window_registers(train, 2, quadrants);
}

WMPA getxmx(const char *name)
{
    int quadrants[] = {0, 2};
    WMPA train = window_timing(name, "xmxX", 2, 0, 0);
    return window_registers(train, 2, quadrants);
}

static void window_adc(WMPA train)
{
    rcvron();
    delay(train.dtaua);
    psg_adc_window(train.npa, 0.0);
    rcvroff();
}

static void window_phase(WMPA train)
{
    getelem(train.tstep, train.istep, train.vstep);
    incr(train.istep);
    add(train.vphase, train.vstep, train.vstep);
}

static void window_pulse(WMPA train, double post)
{
    txphase(train.vstep);
    delay(train.r1);
    xmtron();
    delay(train.pw);
    xmtroff();
    if (post > 0.0)
        delay(post);
}

static void alternating_windows(WMPA train, codeint phase, int pulses, int mrev)
{
    if (strcmp(train.ch, "obs"))
        psg_abort("400-MR windowed pulse trains need the calibrated observe channel");
    getelem(phase, ct, train.vphase);
    obspwrf(train.a);
    if (!mrev)
        obsunblank();
    loop(train.vcycles, train.vcount);
    if (mrev)
        obsblank();
    window_adc(train);
    sub(train.istep, train.istep, train.istep);
    for (int i = 0; i < pulses; ++i) {
        if (i > 0)
            delay(i % 2 == 0 ? train.tau + train.dtau : train.dtau);
        window_phase(train);
        obsunblank();
        window_pulse(train, train.r2);
    }
    if (!mrev)
        obsblank();
    endloop(train.vcount);
    if (!mrev)
        obsunblank();
}

static void paired_windows(WMPA train, codeint phase)
{
    if (strcmp(train.ch, "obs"))
        psg_abort("400-MR windowed pulse trains need the calibrated observe channel");
    getelem(phase, ct, train.vphase);
    obspwrf(train.a);
    loop(train.vcycles, train.vcount);
    for (int i = 0; i < 2; ++i) {
        obsblank();
        delay(train.r2);
        window_adc(train);
        obsunblank();
        if (i == 0)
            sub(train.istep, train.istep, train.istep);
        window_phase(train);
        window_pulse(train, 0.0);
    }
    endloop(train.vcount);
}

void _mrev8(WMPA train, codeint phase) { alternating_windows(train, phase, 8, 1); }
void _br24(WMPA train, codeint phase) { alternating_windows(train, phase, 24, 0); }
void _xx(WMPA train, codeint phase) { paired_windows(train, phase); }
void _xmx(WMPA train, codeint phase) { paired_windows(train, phase); }

WMPA getswwhh4(const char *name)
{
    int quadrants[] = {0, 1, 3, 2};
    WMPA train = window_timing(name, "swwhh4X", 4, 2, 1);
    return window_registers(train, 4, quadrants);
}

void _swwhh4(WMPA train, codeint phase)
{
    if (strcmp(train.ch, "obs"))
        psg_abort("400-MR windowed pulse trains need the calibrated observe channel");
    getelem(phase, ct, train.vphase);
    obspwrf(train.a);
    loop(train.vcycles, train.vcount);
    obsblank();
    window_adc(train);
    obsunblank();
    sub(train.istep, train.istep, train.istep);
    for (int i = 0; i < 2; ++i) {
        if (i != 0)
            delay(train.tau + train.dtau);
        window_phase(train);
        txphase(train.vstep);
        delay(train.r1);
        xmtron();
        delay(train.pw);
        window_phase(train);
        txphase(train.vstep);
        delay(train.pw);
        xmtroff();
        delay(train.r2);
    }
    endloop(train.vcount);
}

WMPA gethssmall(const char *name)
{
    WMPA train = window_timing(name, "hssmallX", 8, 0, 0);
    double first = shape_number(name, "ph1");
    double delta = shape_number(name, "ph2");
    if (!(first >= -360.0 && first <= 360.0 && delta >= -360.0 && delta <= 360.0))
        psg_abort("400-MR HSSMALL fine phases must be within one turn");
    train.va = setvvarname();
    double phase = first * 65536.0 / 360.0;
    initval(phase, train.va);
    train.vb = setvvarname();
    initval(phase + delta * 65536.0 / 360.0, train.vb);
    int quadrants[] = {0, 1, 1, 0, 0, 1, 1, 0};
    return window_registers(train, 8, quadrants);
}

void _hssmall(WMPA train, codeint phase)
{
    if (strcmp(train.ch, "obs"))
        psg_abort("400-MR HSSMALL needs the calibrated observe channel");
    getelem(phase, ct, train.vphase);
    xmtrphase(train.va);
    obspwrf(train.a);
    loop(train.vcycles, train.vcount);
    sub(train.istep, train.istep, train.istep);
    for (int i = 0; i < 8; ++i) {
        window_phase(train);
        obsunblank();
        window_pulse(train, train.r2);
        if (i % 4 == 0)
            xmtrphase(train.vb);
        else if (i % 4 == 2)
            xmtrphase(train.va);
        if (i != 7)
            delay(train.dtau);
    }
    obsblank();
    window_adc(train);
    endloop(train.vcount);
}

WMPA getwpmlg(const char *name)
{
    WMPA train = window_parameters(name, "wpmlgX", "pw");
    double q = shape_number(name, "q");
    if (q == 0.0 || q < -128.0 || q > 128.0 || q != (int)q)
        psg_abort("400-MR windowed PMLG needs a nonzero integral phase step count");
    int half = q < 0.0 ? -(int)q : (int)q;
    train.q = half;
    double sign = q < 0.0 ? -1.0 : 1.0;
    train.dtaua = train.tau - 2.0 * train.pw - train.r1 - train.r2 - train.r3 - train.npa * 1.0e-7;
    double cycles = np / (train.tau * 2.0 * sw);
    train.pw = roundoff(train.pw / half, 12.5e-9);
    if (!(train.pw >= 0.05e-6 && train.pw <= 100e-6 &&
          train.dtaua >= 0.05e-6 && cycles >= 1.0 && cycles < 32769.0))
        psg_abort("400-MR windowed PMLG needs 1–32768 cycles with positive RF and receiver intervals");
    const double phase_step = 360.0 / 65536.0;
    const double delta = 360.0 / (__builtin_sqrt(3.0) * half);
    int phases[256];
    for (int i = 0; i < half; ++i) {
        double ascending = sign * (i * delta + delta / 2.0);
        double descending = 180.0 + sign * ((half - i) * delta - delta / 2.0);
        phases[i] = (int)roundoff(roundphase(ascending, phase_step) / phase_step, 1.0);
        phases[i + half] = (int)roundoff(roundphase(descending, phase_step) / phase_step, 1.0);
    }
    train.vcycles1 = setvvarname();
    train.vcount1 = setvvarname();
    initval(2.0 * half, train.vcycles1);
    train.cycles = (int)cycles;
    train = window_registers(train, 2 * half, phases);
    train.va = setvvarname();
    initval(2048.0, train.va);
    return train;
}


static WMPA window_dumbo_phases(WMPA train, const char *name, int tilted,
                               int steps, int total_steps, int *phases, double cycles,
                               int quadrature)
{
    train.dtaua = train.tau - train.pw - train.r1 - train.r2 - train.r3 - train.npa * 1.0e-7;
    train.pw = roundoff(train.pw / steps, 12.5e-9);
    if (!(train.pw >= 0.05e-6 && train.pw <= 100e-6 &&
          train.dtaua >= 0.05e-6 && cycles >= 1.0 && cycles < 32769.0))
        psg_abort("400-MR windowed DUMBO needs 1–32768 cycles with positive RF and receiver intervals");
    train.vcycles1 = setvvarname();
    train.vcount1 = setvvarname();
    initval(steps, train.vcycles1);
    train.q = steps;
    train.cycles = (int)cycles;
    train = window_registers(train, total_steps, phases);
    double phase = shape_number(name, "ph");
    if (!(phase >= -360.0 && phase <= 360.0))
        psg_abort("400-MR windowed DUMBO phase offset must be within one turn");
    const double phase_step = 360.0 / 65536.0;
    int offset = (int)roundoff(roundphase(phase, phase_step) / phase_step, 1.0);
    tsadd(train.tstep, offset, 65536);
    train.va = setvvarname();
    if (tilted) {
        train.vb = setvvarname();
        train.vc = setvvarname();
    }
    initval(quadrature, train.va);
    return train;
}

static WMPA window_dumbo(const char *name, int tilted)
{
    WMPA train = window_parameters(name, tilted ? "wdumbotX" : "wdumboX",
                                    tilted ? "pw1" : "pw");
    if (tilted) {
        train.t1 = shape_number(name, "pw2");
        if (!(train.t1 >= 0.05e-6 && train.t1 <= 100e-6))
            psg_abort("400-MR windowed DUMBO tilt pulse width is out of range");
    }
    int phases[64];
    psg_dumbo_fine_phases(phases);
    return window_dumbo_phases(train, name, tilted, 64, 64, phases,
                               np / (train.tau * 2.0 * sw), 2048);
}

WMPA getwdumbo(const char *name) { return window_dumbo(name, 0); }
WMPA getwdumbot(const char *name) { return window_dumbo(name, 1); }

WMPA getwdumbogen(const char *name, const char *coefficients)
{
    if (!coefficients[0] || strlen(coefficients) > 20)
        psg_abort("400-MR Fourier DUMBO coefficient suffix length is out of range");
    WMPA train = window_parameters(name, "wdumboX", "pw");
    const double steps = shape_number(coefficients, "q");
    const double supercycle = shape_number(coefficients, "sc");
    if (!(steps >= 2 && steps <= 512 && steps == (int)steps && (int)steps % 2 == 0 &&
          (supercycle == 0 || supercycle == 1)))
        psg_abort("400-MR Fourier DUMBO needs 2–512 even steps and supercycle 0 or 1");
    const double pairs = np / (train.tau * 4.0 * sw);
    if (!(pairs >= 1.0 && pairs < 16385.0))
        psg_abort("400-MR Fourier DUMBO needs 1–16384 pairs of acquisition windows");
    const char *keys[] = {"ca1", "ca2", "ca3", "ca4", "ca5", "ca6",
                          "cb1", "cb2", "cb3", "cb4", "cb5", "cb6"};
    double values[12];
    for (int index = 0; index < 12; ++index)
        values[index] = shape_number(coefficients, keys[index]);
    int phases[1024];
    psg_dumbo_fourier_phases((int)steps, (int)supercycle, values, phases);
    return window_dumbo_phases(train, name, 0, (int)steps,
                               (int)steps * (1 + (int)supercycle), phases, 2 * (int)pairs, 16384);
}

static void windowed_fine_phase(WMPA train, codeint phase, int tilted)
{
    if (strcmp(train.ch, "obs"))
        psg_abort("400-MR windowed fine-phase trains need the calibrated observe channel");
    getelem(phase, ct, train.vphase);
    if (tilted) {
        add(train.vphase, one, train.vb);
        add(train.vphase, three, train.vc);
    }
    mult(train.vphase, train.va, train.vphase);
    if (tilted) {
        mult(train.vb, train.va, train.vb);
        mult(train.vc, train.va, train.vc);
    }
    obspwrf(train.a);
    obsunblank();
    if (!tilted)
        sub(train.istep, train.istep, train.istep);
    loop(train.vcycles, train.vcount);
    if (tilted) {
        xmtrphase(train.vb);
        xmtron();
        delay(train.t1);
        xmtroff();
    }
    obsblank();
    window_adc(train);
    obsunblank();
    delay(train.r1);
    if (tilted) {
        sub(train.istep, train.istep, train.istep);
        xmtrphase(train.vc);
    }
    xmtron();
    if (tilted)
        delay(train.t1);
    loop(train.vcycles1, train.vcount1);
    window_phase(train);
    xmtrphase(train.vstep);
    delay(train.pw);
    endloop(train.vcount1);
    xmtroff();
    delay(train.r2);
    endloop(train.vcount);
    obsunblank();
}

void _wpmlg(WMPA train, codeint phase) { windowed_fine_phase(train, phase, 0); }
void _wdumbo(WMPA train, codeint phase) { windowed_fine_phase(train, phase, 0); }
void _wdumbot(WMPA train, codeint phase) { windowed_fine_phase(train, phase, 1); }
