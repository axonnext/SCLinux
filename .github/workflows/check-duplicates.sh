#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
# Checks the libraries of the Linux build, including build tools and procedural macros. A library that
# comes in twice makes SpaceClarity larger and has to be updated twice. See DEPENDENCIES.md. Those in the
# programs themselves also need their licence texts in ThirdParty.txt, or in another file that is given.
set -euo pipefail
notices=${1:+$(realpath "$1")}
cd "$(dirname "$0")/../.."
notices=${notices:-ThirdParty.txt}
target=x86_64-unknown-linux-gnu

# check EDGES LIBRARY=VERSIONS... names the libraries that may have more than one version, and how many.
# Fewer always pass.
check() {
    local edges=$1
    shift
    # Cargo marks a library that it has already listed with (*).
    cargo tree --locked --target "$target" --edges "$edges" --prefix none |
        awk -v edges="$edges" -v limits="$*" '
            BEGIN {
                count = split(limits, pairs, " ")
                for (i = 1; i <= count; i++) { split(pairs[i], pair, "="); most[pair[1]] = pair[2] }
            }
            $2 !~ /^v[0-9]+\.[0-9]+\.[0-9]+/ { print "Unexpected cargo tree output: " $0; failed = 1; next }
            !(($1, $2) in seen) { seen[$1, $2] = 1; versions[$1]++; list[$1] = list[$1] " " $2 }
            END {
                for (name in versions) {
                    libraries++
                    limit = (name in most) ? most[name] : 1
                    if (versions[name] > limit) {
                        print name " has " versions[name] " versions (" edges "), more than " limit ":" list[name]
                        failed = 1
                    }
                }
                if (failed || !libraries) exit 1
                print "PASS " libraries " libraries (" edges ")"
            }'
}

linked=(calloop=2 calloop-wayland-source=2 foldhash=2 hashbrown=3 linux-raw-sys=2 miniz_oxide=2 phf=2
    phf_shared=2 rustix=2 smithay-client-toolkit=2 thiserror=2 tiny-skia=2 tiny-skia-path=2)
check normal,build "${linked[@]}" hashbrown=4 smol_str=2 syn=2 thiserror-impl=2
# These libraries end up in the programs. The other versions only serve build tools.
check normal,no-proc-macro "${linked[@]}"

# Every line of the index in the notices has a library, its licence and the texts that belong to it.
cargo tree --locked --target "$target" --edges normal,no-proc-macro --prefix none |
    awk '
        NR == FNR {
            if (split($0, part, / \| /) == 3 && part[1] ~ /^[^ ]+ [0-9]+\.[0-9]+\.[0-9]+[^ ]*$/) texts[part[1]] = part[3]
            if ($0 ~ /^\[[0-9a-f]+\]$/) there[substr($0, 2, length($0) - 2)] = 1
            next
        }
        $1 == "spaceclarity" { next }
        {
            library = $1 " " substr($2, 2)
            if (library in seen) next
            seen[library] = 1
            libraries++
            count = split(texts[library], ids, ", ")
            if (!count) { print library " has no licence text in the notices."; failed = 1 }
            for (i = 1; i <= count; i++)
                if (!(ids[i] in there)) { print library " refers to the missing text " ids[i] "."; failed = 1 }
        }
        END {
            if (failed || !libraries) exit 1
            print "PASS the notices cover the " libraries " libraries of the programs"
        }' "$notices" -
