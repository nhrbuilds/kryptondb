#!/usr/bin/env python3
"""A host headroom budget, shared by every benchmark on this machine.

WHY THIS EXISTS. A benchmark that saturates the machine does not measure
the two servers; it measures the machine's saturation. An earlier round of
work on this host ran 16-thread probes, eight client processes and a
parallel test suite at once, and the resulting "the host is loaded"
readings were largely self-inflicted: the load being measured against was
created by the measurement.

THE RULE. A harness may use only PART of the machine, and it must say
which part it used. Concretely:

  * CPU: the harness is pinned to a subset of cores, so the kernel cannot
    place its work on every core. Two cores are always left unpinned for
    the desktop and anything else the owner is running, and the harness
    is niced so it yields when they compete.
  * RAM: the harness refuses to start unless the machine already has
    free memory, and it records how much it used.
  * LOAD: the harness refuses to start when the machine is ALREADY busy,
    because then the reading would be about the other work, not the
    servers. The refusal names the load so it can be judged, and
    `--allow-loaded` exists for the case where the owner says "run
    anyway" — the result file then records that it was forced.

Nothing here changes WHAT is measured: worker counts stay as the plan
names them. Only the placement of the work changes. Every result file
written by a harness that imports this module carries the budget line, so
two results taken under different budgets are visibly different results.

WHAT THIS HOST'S BUDGET ACTUALLY LOOKS LIKE (measured 2026-12-05).
The ceiling above is a fraction of the CORE COUNT, and on this host the
machine is not idle even when nothing of ours runs: the owner's desktop
app and a php worker hold the load average at ~4.0-4.2 of 8 cores. So the
headroom this budget actually leaves is about 0.6, not 4.8, and two
consequences follow.

  * A round must be PACED. `load1` is a lagging one-minute average, so a
    harness's own previous round keeps it above the ceiling for minutes
    afterwards. Waiting once per campaign is not enough; the wait has to
    happen before EVERY measurement, and it has to wait for the load to
    come back to the FOREIGN BASELINE rather than to zero. A wait that
    aims at zero never returns on this host and the campaign stalls.
  * A refusal is not evidence of a busy machine. It is often the previous
    round's own residue. The load line in the refusal names the number
    that caused it, so it can be read against the baseline above.
"""

from __future__ import annotations

import argparse
import os
import resource
from pathlib import Path

# Cores left entirely alone for the desktop and the owner's other work.
RESERVED_CORES = 2
# Fraction of the CORES a harness may pin itself to, before the reserve.
CPU_FRACTION = 0.5
# Fraction of CURRENTLY AVAILABLE memory a harness may plan to use.
MEM_FRACTION = 0.5
# Free memory below this is treated as "the machine is already full".
MIN_AVAILABLE_MB = 4096
# Load average above which the machine is considered already busy.
LOAD_FRACTION = 0.6


def read_host() -> dict:
    """The facts a budget is computed from, all read from the kernel."""
    # The machine's real core count, NOT the inherited affinity: a caller
    # that already pinned itself with taskset must not make this module
    # believe the machine is smaller than it is.
    cores = os.cpu_count() or len(os.sched_getaffinity(0))
    mem_total_kb = mem_avail_kb = swap_total_kb = swap_free_kb = 0
    for line in Path("/proc/meminfo").read_text().splitlines():
        key, _, rest = line.partition(":")
        value = int(rest.strip().split()[0])
        if key == "MemTotal":
            mem_total_kb = value
        elif key == "MemAvailable":
            mem_avail_kb = value
        elif key == "SwapTotal":
            swap_total_kb = value
        elif key == "SwapFree":
            swap_free_kb = value
    load1, load5, load15 = os.getloadavg()
    return {
        "cores": cores,
        "inherited_cores": len(os.sched_getaffinity(0)),
        "mem_total_mb": mem_total_kb // 1024,
        "mem_available_mb": mem_avail_kb // 1024,
        "swap_used_mb": (swap_total_kb - swap_free_kb) // 1024,
        "load1": load1,
        "load5": load5,
        "load15": load15,
    }


def budget(host: dict | None = None) -> dict:
    """How much of the machine this harness is allowed to take."""
    host = host or read_host()
    usable = max(1, min(
        host["cores"] - RESERVED_CORES,
        int(host["cores"] * CPU_FRACTION),
        host["inherited_cores"],
    ))
    return {
        **host,
        "allowed_cores": usable,
        "allowed_mem_mb": int(host["mem_available_mb"] * MEM_FRACTION),
        "load_ceiling": round(host["cores"] * LOAD_FRACTION, 2),
    }


def apply(plan: dict, nice: int = 10) -> dict:
    """Pin this process (and everything it spawns) to the allowed cores.

    Affinity is inherited across fork and exec, so a multiprocessing pool
    created after this call is confined too. Returns the cores actually
    pinned, so the result file can state them.
    """
    available = sorted(os.sched_getaffinity(0))
    pinned = available[: plan["allowed_cores"]]
    os.sched_setaffinity(0, set(pinned))
    try:
        os.nice(nice)
    except OSError:  # pragma: no cover - already at the floor
        pass
    return pinned


def guard(plan: dict, allow_loaded: bool, need_mb: int = 0) -> None:
    """Refuse to measure a machine that is already busy or already full.

    `need_mb` is what THIS harness expects to hold: the caller passes its
    own estimate, and the run is refused when the machine cannot spare it
    without eating into the reserve.
    """
    problems = []
    if plan["load1"] > plan["load_ceiling"] and not allow_loaded:
        problems.append(
            f"load average {plan['load1']:.2f} is above the ceiling "
            f"{plan['load_ceiling']} for {plan['cores']} cores"
        )
    required = max(MIN_AVAILABLE_MB, need_mb)
    if plan["mem_available_mb"] < required and not allow_loaded:
        problems.append(
            f"only {plan['mem_available_mb']} MB available, "
            f"{required} MB required"
        )
    if need_mb > plan["allowed_mem_mb"] and not allow_loaded:
        problems.append(
            f"this harness needs about {need_mb} MB, more than the "
            f"{plan['allowed_mem_mb']} MB this machine can spare right now"
        )
    if problems:
        raise SystemExit(
            "refusing to benchmark a busy machine:\n  - "
            + "\n  - ".join(problems)
            + "\nThis reading would describe the other work, not the servers. "
            "Wait for it to settle, or pass --allow-loaded to run anyway "
            "(the result file will record that it was forced)."
        )


def describe(plan: dict, pinned: list[int], allow_loaded: bool) -> str:
    """One line for the result file: what the machine looked like, and what was taken."""
    own_kb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return (
        f"Host: {plan['cores']} cores, {plan['mem_total_mb']} MB RAM "
        f"({plan['mem_available_mb']} MB available at start, "
        f"{plan['swap_used_mb']} MB swap in use); "
        f"load {plan['load1']:.2f}/{plan['load5']:.2f}/{plan['load15']:.2f}. "
        f"This run was pinned to cores {pinned} (of {plan['cores']}), niced, "
        f"and its own peak RSS was {own_kb // 1024} MB."
        + (" FORCED on a busy machine." if allow_loaded else "")
    )


def load_after() -> str:
    """The load average at the END of the run, for the result file."""
    load1, load5, load15 = os.getloadavg()
    return f"Load at end of run: {load1:.2f}/{load5:.2f}/{load15:.2f}."


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The two flags every harness shares."""
    parser.add_argument(
        "--allow-loaded",
        action="store_true",
        help="run even when the machine is already busy (recorded in the result)",
    )


def start(args: argparse.Namespace, need_mb: int = 0) -> tuple[dict, list[int], str]:
    """The whole budget, in one call: read, guard, pin, describe."""
    plan = budget()
    guard(plan, args.allow_loaded, need_mb)
    pinned = apply(plan)
    return plan, pinned, describe(plan, pinned, args.allow_loaded)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-loaded", action="store_true")
    args = parser.parse_args()
    plan = budget()
    guard(plan, args.allow_loaded)
    print(describe(plan, apply(plan), args.allow_loaded))
