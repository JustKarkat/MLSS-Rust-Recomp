// mlss-rs integration: headless-able player for the MLSS (US) recompiled
// corpus. Same shape as packaging/web/main.cpp — the runtime owns the boot,
// the corpus defines the dispatch table, the BIOS is the recompiled LLE one.
#include "runtime.h"

int main(int argc, char** argv) { return gbarecomp::run_game(argc, argv); }
