"""Staging shared by the A/B harnesses: time fresh copies, never the files the caller named.

How long ago a binary's file was written moves its startup time (#7389): on terminus
(WSL2) a freshly copied binary started about 12% faster than the same bytes in a file
`strip` had rewritten minutes earlier. So two binaries of different ages compare their
ages, and a control made from one copy reports a change that does not exist.
`ab-cli.py`, `perf-ab.py` and `rss-ab.py` all stage their sides here (#8995).

Standard library only.
"""

import os
import shutil
import sys

# Names the CLI dispatches on: a copy of one of these keeps its name.
ALIASES = ("sjq", "syq", "sjq-locate", "syq-locate", "jq", "yq")


def stage_binaries(sources, work, sides):
    """Copy each side's binary into `work`, all at the same moment, and return the copies.

    The directory names are one letter each and the copies are named `succinctly`, so that
    their `argv[0]`s have one length; a side named for a multi-call alias keeps its name,
    which the binary dispatches on. A copy that cannot be run ends the run, named by its
    side (`sides`, one name per source) and the caller's file. The caller owns `work` and
    removes it."""
    letters = "abcdefghij"
    if len(sources) > len(letters):
        raise ValueError(f"at most {len(letters)} sides, got {len(sources)}")
    copies = []
    for letter, side, source in zip(letters, sides, sources):
        # A bare command name is the one on PATH, as it was when the file itself was run.
        found = source if os.path.dirname(source) else shutil.which(source)
        name = os.path.basename(source)
        directory = os.path.join(work, letter)
        os.mkdir(directory)
        copy = os.path.join(directory, name if name in ALIASES else "succinctly")
        try:
            shutil.copy2(found or source, copy)
        except OSError as e:
            sys.exit(f"cannot copy {source} to time it: {e}")
        # False for a file with no execute bit, and on a filesystem mounted noexec.
        if not os.access(copy, os.X_OK):
            sys.exit(f"cannot run {side} ({source}): its copy is not executable. If {work} "
                     f"does not allow execution, set TMPDIR to a directory that does.")
        copies.append(copy)
    return copies
