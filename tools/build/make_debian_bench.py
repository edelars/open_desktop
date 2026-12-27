#!/usr/bin/env python3
"""Build Debian userland artifacts and one GPT ESP+ext4 firmware disk.

The base system comes from the Debian netinst ISO in the project tree (`iso/`), the
kernel, fio and initramfs-tools from the Debian mirror. A Docker builder (Debian 13,
linux/amd64) makes the ext4 rootfs, kernel and initramfs; the host-side image tool then
combines the FAT32 ESP and ext4 rootfs into one GPT firmware disk. The initramfs mounts
that rootfs and runs `bench/run.sh`; the mode comes from the kernel command line (`od.nonce=bench-...`),
so one image serves every test mode, including the ELF map and same-process PC snapshot diagnostics. The payload and versions are recorded in
`work/debian-bench/out/manifest.json`; the procedure and the run commands are in
`docs/testing/DEBIAN_BENCH.md`.

    python3 tools/build/make_debian_bench.py
    python3 tools/bench/debian_bench.py --vcpus 1 --mode disk
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / "work" / "debian-bench"
DEFAULT_ISO = ROOT / "iso" / "debian-13.7.0-amd64-netinst.iso"
ISO_TREE = WORK / "iso-tree"
GEEKBENCH = WORK / "geekbench"
BUILD = WORK / "build"
OUT = WORK / "out"
MAKE_TEST_DISK = ROOT / "tools" / "build" / "make_test_disk.py"
# debian:13; docker selects the linux/amd64 variant for the build. The multi-arch manifest
# observed on 2026-12-07 was sha256:3cda3ca472ce45507a5109c6a3907093e24d9ae67d55954c9a07a45665dafba2.
BUILDER_IMAGE = "debian:13"
# The Geekbench 6.3.0 payload was extracted from this image (docker create/export, /opt/geekbench);
# its files are kept in work/ and never in Git.
GEEKBENCH_SOURCE = "davidsarkany/geekbench@sha256:7b7688c7bc6676212d0a6102ff88d188b7c3669afaf78a9b2d67f41f0a433ff7"

# Runs inside debian:13 linux/amd64. Mounts: /iso (the extracted netinst tree),
# /geekbench (the Geekbench payload), /out (the artifacts).
CONTAINER_BUILD = r"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive

apt-get update
apt-get install -y --no-install-recommends debootstrap e2fsprogs cpio kmod gzip zstd

rm -rf /rootfs
# The base system comes from the netinst ISO in the project tree.
debootstrap --variant=minbase --no-check-gpg trixie /rootfs file:///iso

# The netinst pool carries the installer, not the kernel, fio or initramfs-tools:
# those come from the Debian mirror, and their exact versions are recorded.
echo 'deb http://deb.debian.org/debian trixie main' > /rootfs/etc/apt/sources.list
cp /etc/resolv.conf /rootfs/etc/resolv.conf
mkdir -p /rootfs/usr/share/keyrings
cp /usr/share/keyrings/debian-archive-keyring.gpg /rootfs/usr/share/keyrings/

chroot /rootfs apt-get update
chroot /rootfs apt-get install -y --no-install-recommends \
    linux-image-amd64 initramfs-tools fio libstdc++6 libgcc-s1
test -x /rootfs/usr/bin/setarch
test -x /rootfs/usr/bin/stdbuf
test -x /rootfs/usr/bin/unshare
test -x /rootfs/usr/bin/sha256sum

# Geekbench 6 payload (provenance and hashes are in the documentation).
mkdir -p /rootfs/opt/geekbench
cp -a /geekbench/. /rootfs/opt/geekbench/

mkdir -p /rootfs/bench
cat > /rootfs/bench/s6-smp-init <<'INIT'
#!/bin/sh
# The initramfs init: linux-direct appends rdinit=/s6-smp-init when --rootfs-raw is given.
# Mount the root filesystem from the first NVMe namespace and run the bench script in it.
export PATH=/sbin:/bin:/usr/sbin:/usr/bin
mkdir -p /proc /sys /dev
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2>/dev/null || true
modprobe nvme
modprobe ext4
i=0
while [ ! -b /dev/nvme0n1 ] && [ "$i" -lt 50 ]; do
    sleep 1
    i=$((i + 1))
done
mkdir -p /root
mount -t ext4 -o rw /dev/nvme0n1 /root
mount -t proc proc /root/proc
mount -t sysfs sysfs /root/sys
mount -t devtmpfs devtmpfs /root/dev
exec chroot /root /bench/run.sh
INIT

cat > /rootfs/bench/run.sh <<'RUN'
#!/bin/sh
# PID 1 of the bench guest. The mode comes from the kernel command line that linux-direct
# builds: od.nonce=bench-geekbench or od.nonce=bench-disk. Results go to COM1, which the
# runner report keeps (stop.com1_text).
exec >/dev/console 2>&1 </dev/console
mkdir -p /var/bench
MODE=none
RIP_HIT_EXPECTED_BIAS=
RIP_HIT_EXPECTED_ELF=
RIP_HIT_EXPECTED_SHA256=
SECTION_WINDOW_EXPECTED_ELF=
SECTION_WINDOW_EXPECTED_SHA256=
for word in $(cat /proc/cmdline); do
    case "$word" in
        od.nonce=bench-*) MODE=${word#od.nonce=bench-} ;;
        od.rip-hit-load-bias=*) RIP_HIT_EXPECTED_BIAS=${word#od.rip-hit-load-bias=} ;;
        od.rip-hit-elf=*) RIP_HIT_EXPECTED_ELF=${word#od.rip-hit-elf=} ;;
        od.rip-hit-elf-sha256=*) RIP_HIT_EXPECTED_SHA256=${word#od.rip-hit-elf-sha256=} ;;
        od.section-window-elf=*) SECTION_WINDOW_EXPECTED_ELF=${word#od.section-window-elf=} ;;
        od.section-window-elf-sha256=*) SECTION_WINDOW_EXPECTED_SHA256=${word#od.section-window-elf-sha256=} ;;
    esac
done
echo "ODBENCH-BEGIN mode=$MODE cpus=$(nproc) kernel=$(uname -r) date=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
START=$(date +%s)
STATUS=0
read_section_bench_status() {
    status_file=$1
    value=
    extra=
    if [ ! -r "$status_file" ] || ! exec 3< "$status_file"; then
        return 1
    fi
    if ! IFS= read -r value <&3; then
        exec 3<&-
        return 1
    fi
    if IFS= read -r extra <&3 || [ -n "$extra" ]; then
        exec 3<&-
        return 1
    fi
    exec 3<&-
    case "$value" in
        ''|*[!0-9]*) return 1 ;;
    esac
    printf '%s\n' "$value"
}
rip_hit_progress() {
    awk -v last_marker="$1" '
        {
            line=$0
            sub(/\r$/, "", line)
            sub(/^[[:space:]]+/, "", line)
            sub(/[[:space:]]+$/, "", line)
            marker=""
            if (line == "Single-Core" || line == "Multi-Core") marker=line
            else if (line ~ /^Running .+$/) marker=line
            if (marker != "") current_marker=marker
            if (line == "Multi-Core") {
                multicore=1
                object_detection=0
            } else if (multicore && line == "Running Object Detection") {
                object_detection=1
            } else if (multicore && object_detection && line == "Running Background Blur") {
                found=1
                exit
            }
        }
        END {
            if (current_marker != "" && current_marker != last_marker)
                print "RIP_HIT_PROGRESS marker=" current_marker
            if (found) print "RIP_HIT_FOUND"
        }
    ' "$2"
}
case "$MODE" in
    geekbench)
        cd /opt/geekbench
        ./geekbench6 --cpu || STATUS=$?
        ;;
    geekbench-map)
        cd /opt/geekbench
        setarch --addr-no-randomize ./geekbench6 --cpu &
        launcher=$!
        target=
        attempt=0
        while [ "$attempt" -lt 100 ]; do
            for proc in /proc/[0-9]*; do
                [ -r "$proc/exe" ] || continue
                executable=$(readlink "$proc/exe" 2>/dev/null) || continue
                if [ "$executable" = "/opt/geekbench/geekbench_x86_64" ]; then
                    target=${proc#/proc/}
                    break
                fi
            done
            [ -n "$target" ] && break
            attempt=$((attempt + 1))
            sleep 0.1
        done
        if [ -z "$target" ]; then
            echo "ELF_MAP status=not-found path=/opt/geekbench/geekbench_x86_64"
            STATUS=2
        else
            personality=$(cat "/proc/$target/personality" 2>/dev/null || true)
            if [ -z "$personality" ] || [ $((0x$personality & 262144)) -eq 0 ]; then
                echo "ELF_MAP status=addr-no-randomize-not-set pid=$target personality=${personality:-unavailable} launch=setarch-addr-no-randomize path=/opt/geekbench/geekbench_x86_64"
                STATUS=2
            else
                mapping=$(awk -v pid="$target" -v personality="$personality" '$2 ~ /x/ && $3 == "00000000" && $6 == "/opt/geekbench/geekbench_x86_64" { \
                    split($1, range, "-"); \
                    printf "ELF_MAP status=captured pid=%s start=%s end=%s perms=%s offset=%s personality=%s launch=setarch-addr-no-randomize path=%s\n", pid, range[1], range[2], $2, $3, personality, $6; exit \
                }' \
                    "/proc/$target/maps")
                if [ -n "$mapping" ]; then
                    echo "$mapping"
                else
                    echo "ELF_MAP status=offset-zero-map-not-found pid=$target path=/opt/geekbench/geekbench_x86_64"
                    STATUS=2
                fi
            fi
            kill -TERM "$target" 2>/dev/null || true
        fi
        kill -TERM "$launcher" 2>/dev/null || true
        attempt=0
        while kill -0 "$launcher" 2>/dev/null && [ "$attempt" -lt 5 ]; do
            attempt=$((attempt + 1))
            sleep 0.1
        done
        kill -KILL "$launcher" 2>/dev/null || true
        if [ -n "$target" ]; then
            kill -KILL "$target" 2>/dev/null || true
        fi
        wait "$launcher" 2>/dev/null || true
        ;;
    geekbench-pc-snapshot)
        cd /opt/geekbench
        log=/tmp/geekbench-pc-snapshot.log
        status_file=/tmp/geekbench-pc-snapshot.status
        : > "$log"
        rm -f "$status_file"
        # The host snapshot wrapper waits for this same process to enter Background Blur.
        # Keep the licensed run alive after publishing its verified executable mapping.
        (
            unshare --net -- stdbuf -oL -eL setarch --addr-no-randomize ./geekbench6 --cpu
            benchmark_status=$?
            printf '%s\n' "$benchmark_status" > "$status_file"
            echo "PC_SNAPSHOT_BENCH_EXIT status=$benchmark_status"
            exit 0
        ) 2>&1 | tee "$log" &
        logger=$!
        target=
        attempt=0
        while kill -0 "$logger" 2>/dev/null && [ "$attempt" -lt 100 ]; do
            for proc in /proc/[0-9]*; do
                [ -r "$proc/exe" ] || continue
                executable=$(readlink "$proc/exe" 2>/dev/null) || continue
                if [ "$executable" = "/opt/geekbench/geekbench_x86_64" ]; then
                    target=${proc#/proc/}
                    break
                fi
            done
            [ -n "$target" ] && break
            attempt=$((attempt + 1))
            sleep 0.1
        done
        map_status=not-captured
        if [ -n "$target" ] && kill -0 "$target" 2>/dev/null; then
            personality=$(cat "/proc/$target/personality" 2>/dev/null || true)
            executable=$(readlink "/proc/$target/exe" 2>/dev/null || true)
            elf_sha=$(sha256sum "/proc/$target/exe" 2>/dev/null | awk '{print $1}')
            if [ "$executable" = "/opt/geekbench/geekbench_x86_64" ] \
                && [ -n "$personality" ] && [ $((0x$personality & 262144)) -ne 0 ] \
                && [ "${#elf_sha}" -eq 64 ]; then
                mapping=$(awk -v pid="$target" -v personality="$personality" -v sha="$elf_sha" \
                    '$2 == "r-xp" && $3 == "00000000" && $6 == "/opt/geekbench/geekbench_x86_64" { \
                        split($1, range, "-"); \
                        printf "ELF_MAP status=captured pid=%s start=%s end=%s perms=%s offset=%s personality=%s launch=setarch-addr-no-randomize path=%s sha256=%s\n", pid, range[1], range[2], $2, $3, personality, $6, sha; exit \
                    }' "/proc/$target/maps")
                if [ -n "$mapping" ]; then
                    printf '%s\n' "$mapping"
                    map_status=captured
                fi
            fi
        fi
        if [ "$map_status" != captured ]; then
            echo "ELF_MAP status=not-captured pid=${target:-0} path=/opt/geekbench/geekbench_x86_64"
            STATUS=2
        fi
        wait "$logger" || true
        if benchmark_status=$(read_section_bench_status "$status_file"); then
            STATUS=$benchmark_status
        else
            STATUS=2
        fi
        echo "PC_SNAPSHOT_END mode=$MODE map_status=$map_status"
        ;;
    geekbench-section-window)
        cd /opt/geekbench
        log=/tmp/geekbench-section-window.log
        status_file=/tmp/geekbench-section-window.status
        case "$SECTION_WINDOW_EXPECTED_ELF" in
            geekbench_x86_64|geekbench_avx2) elf_path="/opt/geekbench/$SECTION_WINDOW_EXPECTED_ELF" ;;
            '') SECTION_WINDOW_EXPECTED_ELF=geekbench_x86_64; elf_path=/opt/geekbench/geekbench_x86_64 ;;
            *) elf_path= ;;
        esac
        : > "$log"
        rm -f "$status_file"
        # Keep the full licensed CPU run isolated from uploads. Tee each line to
        # COM1 as it arrives; this mode observes timing markers but never stops it.
        (
            unshare --net -- stdbuf -oL -eL setarch --addr-no-randomize ./geekbench6 --cpu
            benchmark_status=$?
            printf '%s\n' "$benchmark_status" > "$status_file"
            echo "SECTION_BENCH_EXIT status=$benchmark_status"
            exit 0
        ) 2>&1 | tee "$log" &
        logger=$!
        target=
        attempt=0
        map_status=not-captured
        while kill -0 "$logger" 2>/dev/null && [ "$attempt" -lt 100 ]; do
            for proc in /proc/[0-9]*; do
                [ -r "$proc/exe" ] || continue
                executable=$(readlink "$proc/exe" 2>/dev/null) || continue
                if [ -n "$elf_path" ] && [ "$executable" = "$elf_path" ]; then
                    target=${proc#/proc/}
                    break
                fi
            done
            [ -n "$target" ] && break
            attempt=$((attempt + 1))
            sleep 0.1
        done
        if [ -n "$target" ]; then
            executable=$(readlink "/proc/$target/exe" 2>/dev/null || true)
            personality=$(cat "/proc/$target/personality" 2>/dev/null || true)
            observed_sha256=$(sha256sum "/proc/$target/exe" 2>/dev/null | cut -d ' ' -f 1)
            if [ "$executable" = "$elf_path" ] && [ -n "$observed_sha256" ] && [ -n "$personality" ] && [ $((0x$personality & 262144)) -ne 0 ]; then
                mapping=$(awk -v pid="$target" -v personality="$personality" -v elf_path="$elf_path" -v sha256="$observed_sha256" '$2 ~ /x/ && $3 == "00000000" && $6 == elf_path { \
                    split($1, range, "-"); \
                    printf "ELF_MAP status=captured pid=%s start=%s end=%s perms=%s offset=%s personality=%s launch=setarch-addr-no-randomize path=%s sha256=%s\n", pid, range[1], range[2], $2, $3, personality, $6, sha256; exit \
                }' \
                    "/proc/$target/maps")
                if [ -n "$mapping" ]; then
                    echo "$mapping"
                    expected_bias=${RIP_HIT_EXPECTED_BIAS#0x}
                    case "$mapping" in
                        *"start=$expected_bias "*) map_status=verified ;;
                        *) map_status=bias-mismatch ;;
                    esac
                    if [ "$map_status" = verified ]; then
                        if [ -z "$SECTION_WINDOW_EXPECTED_SHA256" ]; then
                            map_status=legacy-unverified
                        elif [ "$observed_sha256" != "$SECTION_WINDOW_EXPECTED_SHA256" ]; then
                            map_status=sha256-mismatch
                        fi
                    fi
                else
                    echo "ELF_MAP status=offset-zero-map-not-found pid=$target path=$elf_path"
                fi
            else
                echo "ELF_MAP status=process-or-personality-mismatch pid=$target personality=${personality:-unavailable} launch=setarch-addr-no-randomize path=${elf_path:-unavailable}"
                map_status=process-or-personality-mismatch
            fi
        else
            echo "ELF_MAP status=not-found path=${elf_path:-unavailable}"
        fi
        # Do not terminate Geekbench at either receipt marker. The guest budget is
        # the outer bound; wait for its full Single-Core + Multi-Core CPU run.
        wait "$logger"
        if benchmark_status=$(read_section_bench_status "$status_file"); then
            :
        else
            benchmark_status=2
        fi
        STATUS=$benchmark_status
        if [ "$map_status" != verified ] && [ "$map_status" != legacy-unverified ]; then
            STATUS=2
        fi
        echo "SECTION_WINDOW_END mode=$MODE map_status=$map_status benchmark_status=$benchmark_status"
        ;;
    geekbench-rip-hit)
        cd /opt/geekbench
        log=/tmp/geekbench-rip-hit.log
        : > "$log"
        case "$RIP_HIT_EXPECTED_ELF" in
            geekbench_x86_64|geekbench_avx2) elf_path="/opt/geekbench/$RIP_HIT_EXPECTED_ELF" ;;
            *) elf_path= ;;
        esac
        if [ -z "$elf_path" ]; then
            STATUS=2
            echo "RIP_HIT_STOP mode=$MODE status=expected-elf-invalid"
        else
            actual_sha256=$(sha256sum "$elf_path" 2>/dev/null | cut -d ' ' -f 1)
            if [ -z "$RIP_HIT_EXPECTED_SHA256" ] || [ "$actual_sha256" != "$RIP_HIT_EXPECTED_SHA256" ]; then
                STATUS=2
                echo "RIP_HIT_STOP mode=$MODE status=expected-elf-hash-mismatch path=$elf_path"
                elf_path=
            fi
        fi
        if [ -n "$elf_path" ]; then
        unshare --net -- stdbuf -oL -eL setarch --addr-no-randomize ./geekbench6 --cpu >"$log" 2>&1 &
        launcher=$!
        echo "RIP_HIT_LOAD status=started elf=$RIP_HIT_EXPECTED_ELF"
        target=
        attempt=0
        marker_seen=0
        map_ok=0
        launch_failed=0
        stop_process() {
            pid=$1
            [ -n "$pid" ] || return
            if kill -0 "$pid" 2>/dev/null; then
                kill -TERM "$pid" 2>/dev/null || true
                wait_attempt=0
                while kill -0 "$pid" 2>/dev/null && [ "$wait_attempt" -lt 50 ]; do
                    wait_attempt=$((wait_attempt + 1))
                    sleep 0.1
                done
                if kill -0 "$pid" 2>/dev/null; then
                    kill -KILL "$pid" 2>/dev/null || true
                fi
            fi
        }
        while kill -0 "$launcher" 2>/dev/null && [ "$attempt" -lt 100 ]; do
            for proc in /proc/[0-9]*; do
                [ -r "$proc/exe" ] || continue
                executable=$(readlink "$proc/exe" 2>/dev/null) || continue
                if [ "$executable" = "$elf_path" ]; then
                    target=${proc#/proc/}
                    break
                fi
            done
            [ -n "$target" ] && break
            attempt=$((attempt + 1))
            sleep 0.1
        done
        if [ -z "$target" ]; then
            launch_failed=1
        fi
        attempt=0
        if [ -n "$target" ]; then
            while kill -0 "$target" 2>/dev/null && [ "$attempt" -lt 100 ]; do
                personality=$(cat "/proc/$target/personality" 2>/dev/null || true)
                if [ -n "$personality" ] && [ $((0x$personality & 262144)) -ne 0 ]; then
                    mapping=$(awk -v pid="$target" -v personality="$personality" -v elf_path="$elf_path" '$2 ~ /x/ && $3 == "00000000" && $6 == elf_path { \
                        split($1, range, "-"); \
                        printf "ELF_MAP status=captured pid=%s start=%s end=%s perms=%s offset=%s personality=%s launch=setarch-addr-no-randomize path=%s\n", pid, range[1], range[2], $2, $3, personality, $6; exit \
                    }' \
                        "/proc/$target/maps")
                    if [ -n "$mapping" ]; then
                        echo "$mapping"
                        expected_bias=${RIP_HIT_EXPECTED_BIAS#0x}
                        case "$mapping" in
                            *"start=$expected_bias "*) map_ok=1 ;;
                        esac
                        break
                    fi
                fi
                attempt=$((attempt + 1))
                sleep 0.1
            done
        fi
        attempt=0
        # The runner's finite retired-instruction budget is the outer bound. Stop at
        # the Multi-Core Object Detection -> Background Blur boundary only.
        last_marker=
        while [ "$map_ok" -eq 1 ] && [ -n "$target" ] && kill -0 "$target" 2>/dev/null && [ "$attempt" -lt 36000 ]; do
            progress_output=$(rip_hit_progress "$last_marker" "$log")
            progress_status=$?
            if [ "$progress_status" -ne 0 ]; then
                STATUS=2
                echo "RIP_HIT_PROGRESS status=error source=awk"
                break
            fi
            progress_found=0
            while IFS= read -r progress_line; do
                case "$progress_line" in
                    "RIP_HIT_PROGRESS marker="*)
                        echo "$progress_line"
                        last_marker=${progress_line#RIP_HIT_PROGRESS marker=}
                        ;;
                    RIP_HIT_FOUND) progress_found=1 ;;
                esac
            done <<EOF
$progress_output
EOF
            if [ "$progress_found" -eq 1 ]; then
                marker_seen=1
                break
            fi
            attempt=$((attempt + 1))
            sleep 1
        done
        stop_process "$target"
        stop_process "$launcher"
        wait "$launcher" 2>/dev/null || true
        cat "$log"
        if [ "$launch_failed" -eq 1 ]; then
            STATUS=2
            echo "RIP_HIT_STOP mode=$MODE status=launch-failed reason=target-not-found-or-network-isolation-unavailable"
        elif [ "$map_ok" -eq 1 ] && [ "$marker_seen" -eq 1 ]; then
            STATUS=0
            echo "RIP_HIT_STOP mode=$MODE status=marker section=Multi-Core sequence=Running Object Detection>Running Background Blur"
        else
            STATUS=2
            if [ "$map_ok" -ne 1 ]; then
                echo "RIP_HIT_STOP mode=$MODE status=load-bias-unverified section=Multi-Core sequence=Running Object Detection>Running Background Blur"
            else
                echo "RIP_HIT_STOP mode=$MODE status=marker-not-reached section=Multi-Core sequence=Running Object Detection>Running Background Blur"
            fi
        fi
        fi
        ;;
    disk)
        cd /var/bench
        for spec in \
            "seqwrite --rw=write --bs=1M --iodepth=8" \
            "seqread --rw=read --bs=1M --iodepth=8" \
            "randwrite --rw=randwrite --bs=4k --iodepth=16" \
            "randread --rw=randread --bs=4k --iodepth=16"; do
            set -- $spec
            name=$1
            shift
            echo "ODBENCH-FIO-BEGIN $name"
            fio --name="$name" --filename=/var/bench/fio.dat --size=256M --direct=1 \
                --ioengine=libaio --time_based --runtime=10 --group_reporting "$@" \
                --output-format=terse || STATUS=$?
            echo "ODBENCH-FIO-END $name status=$STATUS"
        done
        ;;
    *)
        echo "no mode: boot with od.nonce=bench-geekbench, bench-disk, bench-geekbench-map, bench-geekbench-rip-hit, bench-geekbench-section-window, or bench-geekbench-pc-snapshot"
        ;;
esac
echo "ODBENCH-END mode=$MODE seconds=$(( $(date +%s) - START )) status=$STATUS"
sync
# The minimal image has no poweroff command: ask the kernel directly (sysrq), then
# write ACPI S5 (PM1a_CNT 0x604, SLP_TYP 5 | SLP_EN) as a fallback.
echo 1 > /proc/sys/kernel/sysrq 2>/dev/null
echo o > /proc/sysrq-trigger 2>/dev/null
printf '\000\064' | dd of=/dev/port bs=1 seek=$((0x604)) conv=notrunc 2>/dev/null
sleep 30
echo c > /proc/sysrq-trigger 2>/dev/null
RUN
chmod 755 /rootfs/bench/s6-smp-init /rootfs/bench/run.sh


# initramfs: only the modules the bench init needs, plus the init itself.
echo nvme >> /rootfs/etc/initramfs-tools/modules
echo ext4 >> /rootfs/etc/initramfs-tools/modules
sed -i 's/^MODULES=.*/MODULES=list/' /rootfs/etc/initramfs-tools/initramfs.conf
mkdir -p /rootfs/etc/initramfs-tools/hooks
cat > /rootfs/etc/initramfs-tools/hooks/bench <<'HOOK'
#!/bin/sh
PREREQ=""
prereqs() { echo "$PREREQ"; }
case "$1" in
    prereqs) prereqs; exit 0 ;;
esac
. /usr/share/initramfs-tools/hook-functions
copy_exec /bench/s6-smp-init /s6-smp-init
HOOK
chmod 755 /rootfs/etc/initramfs-tools/hooks/bench
chroot /rootfs update-initramfs -c -k all

truncate -s 8G /out/rootfs.raw
mkfs.ext4 -q -F -L OD-BENCH -d /rootfs /out/rootfs.raw
tune2fs -l /out/rootfs.raw | awk '/Filesystem UUID/ {print $3}' > /out/rootfs.uuid

cp /rootfs/boot/vmlinuz-* /out/vmlinuz
cp /rootfs/boot/initrd.img-* /out/initrd.img

chroot /rootfs dpkg-query -W -f='${Package} ${Version}\n' > /out/packages.txt
mke2fs -V 2>&1 | sed -n '1p' > /out/builder.txt
sha256sum /out/vmlinuz /out/initrd.img /out/rootfs.raw > /out/sha256.txt
du -sh /rootfs /out/rootfs.raw /out/initrd.img
"""


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(command: list[str], **kwargs) -> subprocess.CompletedProcess:
    print("+", " ".join(command), flush=True)
    return subprocess.run(command, check=True, **kwargs)


def build_firmware_disk(out: Path) -> None:
    """Create the pristine one-disk firmware base after the container build."""
    run([
        sys.executable, str(MAKE_TEST_DISK),
        "--combined-fat32-rootfs", "--rootfs", str(out / "rootfs.raw"),
        "--bootx64", str(out / "vmlinuz"),
        "--boot-file", f"INITRD.IMG={out / 'initrd.img'}",
        "--out", str(out / "firmware-disk.raw"),
        "--layout-out", str(out / "firmware-disk-layout.json"),
    ])


def remove_tree(path: Path) -> None:
    """Remove a tree extracted from the ISO: its directories are read-only (0555)."""
    for root, directories, _ in os.walk(path):
        for directory in directories:
            os.chmod(Path(root) / directory, 0o700)
    shutil.rmtree(path)


def extract_iso(iso: Path) -> None:
    marker = ISO_TREE / ".iso-sha256"
    digest = sha256_file(iso)
    if marker.is_file() and marker.read_text().strip() == digest:
        return
    if ISO_TREE.exists():
        remove_tree(ISO_TREE)
    ISO_TREE.mkdir(parents=True, exist_ok=True)
    run(["bsdtar", "-xf", str(iso), "-C", str(ISO_TREE)])
    marker.write_text(digest + "\n")


def write_manifest(out: Path, iso: Path, geekbench_dir: Path, builder: str) -> dict:
    """The provenance of one build: inputs, package versions and artifact hashes."""
    packages = dict(
        line.split(" ", 1)
        for line in (out / "packages.txt").read_text().splitlines()
        if " " in line
    )
    artifacts = {
        name: sha256_file(out / name)
        for name in ("vmlinuz", "initrd.img", "rootfs.raw", "firmware-disk.raw")
    }
    manifest = {
        "source_iso": {"path": str(iso), "sha256": sha256_file(iso)},
        "builder": {
            "image": builder,
            "mke2fs": (out / "builder.txt").read_text().strip(),
        },
        "geekbench": {
            "source_image": GEEKBENCH_SOURCE,
            "version": "6.3.0",
            "geekbench6_sha256": sha256_file(geekbench_dir / "geekbench6"),
            "x86_64_sha256": sha256_file(geekbench_dir / "geekbench_x86_64"),
            "avx2_sha256": sha256_file(geekbench_dir / "geekbench_avx2"),
            "plar_sha256": sha256_file(geekbench_dir / "geekbench.plar"),
            "workload_sha256": sha256_file(geekbench_dir / "geekbench-workload.plar"),
        },
        "packages": {
            name: packages.get(name)
            for name in ("linux-image-amd64", "fio", "initramfs-tools", "libc6")
        },
        "artifacts": artifacts,
        "firmware_disk_layout": json.loads((out / "firmware-disk-layout.json").read_text()),
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--iso", type=Path, default=DEFAULT_ISO)
    parser.add_argument("--geekbench-dir", type=Path, default=GEEKBENCH)
    parser.add_argument("--out", type=Path, default=OUT)
    parser.add_argument("--builder", default=BUILDER_IMAGE)
    parser.add_argument(
        "--manifest-only",
        action="store_true",
        help="rewrite manifest.json from the existing artifacts (no build)",
    )
    args = parser.parse_args(argv)

    if not args.iso.is_file():
        print(f"missing Debian ISO: {args.iso}", file=sys.stderr)
        return 2
    if not (args.geekbench_dir / "geekbench6").is_file():
        print(
            f"missing the Geekbench payload in {args.geekbench_dir}\n"
            "extract it once from the pinned image (kept in work/, never in Git):\n"
            f"  docker pull --platform linux/amd64 {GEEKBENCH_SOURCE}\n"
            f"  id=$(docker create --platform linux/amd64 {GEEKBENCH_SOURCE})\n"
            "  docker export \"$id\" -o /tmp/geekbench.tar\n"
            "  bsdtar -xf /tmp/geekbench.tar -C /tmp opt/geekbench\n"
            f"  mv /tmp/opt/geekbench {args.geekbench_dir}\n"
            "  docker rm \"$id\"",
            file=sys.stderr,
        )
        return 2
    if shutil.which("docker") is None and not args.manifest_only:
        print("docker is not on PATH", file=sys.stderr)
        return 2
    if args.manifest_only:
        print(
            json.dumps(
                write_manifest(args.out, args.iso, args.geekbench_dir, args.builder),
                indent=2,
            )
        )
        return 0

    extract_iso(args.iso)
    BUILD.mkdir(parents=True, exist_ok=True)
    args.out.mkdir(parents=True, exist_ok=True)
    recipe = BUILD / "build.sh"
    recipe.write_text(CONTAINER_BUILD)
    run(
        [
            "docker", "run", "--rm", "--platform", "linux/amd64",
            "-v", f"{ISO_TREE}:/iso:ro",
            "-v", f"{args.geekbench_dir.resolve()}:/geekbench:ro",
            "-v", f"{args.out.resolve()}:/out",
            "-v", f"{recipe.resolve()}:/build.sh:ro",
            args.builder, "bash", "/build.sh",
        ]
    )

    build_firmware_disk(args.out)

    manifest = write_manifest(args.out, args.iso, args.geekbench_dir, args.builder)
    print(json.dumps(manifest, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
