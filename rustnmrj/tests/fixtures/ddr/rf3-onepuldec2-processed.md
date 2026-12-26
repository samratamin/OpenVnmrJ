# Original Solidspack onepuldec2 C and archive labels

`sites/400mr-rf3/psglib/rnrforgone.c` is the repository's
`src/solidspack/psglib/onepuldec2.c`, with line endings and trailing
whitespace normalized. The alternate sequence name exercises custom C
compilation. The installed `onepuldec2` name also has a native stock plan.

The original NVPSG oracle compiled the same C source in a network-disabled
Ubuntu container. It emitted complete controller records and the four
channel assignments followed by
`groupcopy('current','processed','acquisition')`.
The fixture procpar files start with `obs` in each channel field so
the default labels cannot hide a missing archive edit.

The offline original Vnmrbg command copied CURRENT to PROCESSED, executed
the captured command stream, and saved the resulting PROCESSED records.
The four channel records in `rf3-onepuldec2-processed.procpar` retain their
original protection, groups, subtype, enumerals and active flags.
