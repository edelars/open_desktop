BG42, quantum boundary costs: BG39 long guest and BG36 runner B.

Run from /Users/senya/projects/open_desktop, UID/EUID 501 and nice -5; no ambient OD_ variables:
  sudo -n nice -n -5 su senya -c 'cd /Users/senya/projects/open_desktop && /bin/sh /private/tmp/od-iret-1214/bg42-lab/series.sh > /private/tmp/od-iret-1214/bg42-lab/series.log 2>&1'
  python3 /private/tmp/od-iret-1214/bg42-lab/audit.py --series series --out /private/tmp/od-iret-1214/bg42-lab/series-results.json
  sudo -n nice -n -5 su senya -c 'cd /Users/senya/projects/open_desktop && /bin/sh /private/tmp/od-iret-1214/bg42-lab/reverse.sh > /private/tmp/od-iret-1214/bg42-lab/reverse.log 2>&1'
  python3 /private/tmp/od-iret-1214/bg42-lab/audit.py --series reverse --out /private/tmp/od-iret-1214/bg42-lab/reverse-results.json

Each series has 16 runs (S and P in each of eight slots); ABBAABBA then BAABBAAB, 32 total. A uses OD_WINDOWS_2P_QUANTUM=4096, B=65536; both execute the same sealed runner B and identical long guest. Four vCPUs, S one worker and P four; report quantum is checked on every run and independently in audit. The guest checks all lanes, MXCSR and page sums; runner counters, serial transcript, markers, hashes, child PID/UID/nice and times are validated as in BG39.

The two working.raw files are private cp -c clones of pristine project rootfs, not the used BG39 disks; initial preflight rehashes both and the pristine source. Reverse retains the private disks after the forward series and checks sizes and immutable inputs. Input and runner seals bind every guest artifact and host firmware/kernel; scripts and seals are checked by setup.sha256. Each run creates a new output directory.

The included generate.py produces scale and series scripts once from BG39 long and refuses overwrites. Runtime depends on project firmware and kernel, not the BG39 directory. No VM or benchmark has been run during preparation.
