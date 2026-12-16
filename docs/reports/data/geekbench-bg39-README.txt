BG39, ISSUE-876: short and long sticky workloads

From /Users/senya/projects/open_desktop, as UID 501/nice -5:
  sudo -n nice -n -5 su senya -c 'cd /Users/senya/projects/open_desktop && /bin/sh /private/tmp/od-iret-1214/bg39-lab/series.sh > /private/tmp/od-iret-1214/bg39-lab/series.log 2>&1'
  python3 /private/tmp/od-iret-1214/bg39-lab/audit-series.py --out /private/tmp/od-iret-1214/bg39-lab/short/results.json
  sudo -n nice -n -5 su senya -c 'cd /Users/senya/projects/open_desktop && /bin/sh /private/tmp/od-iret-1214/bg39-lab/reverse.sh > /private/tmp/od-iret-1214/bg39-lab/reverse.log 2>&1'
  python3 /private/tmp/od-iret-1214/bg39-lab/audit-reverse.py --out /private/tmp/od-iret-1214/bg39-lab/short/reverse.json

Each series: 32 runs, 4 vCPU, S=1 and P=4 workers; first ABBAABBA, reverse BAABBAAB. First points S/P3900..3907; reverse S/P3910..3917. Markers, full guest check, checksums, counters, SHA, PID/UID/nice are checked. Results never overwrite.

Each guest C exactly matches the corresponding BG37 sticky guest except ITERATIONS. short=4194304: four final accumulators are +2^22, -2^22, +2^23, -2^23. long=16777216: +2^24, -2^24, +2^25, -2^25. MXCSR 0x1f80 at entry, 0x1fa0 at exit. Page sums and all four lanes are checked by each guest.

Four independent prepared working.raw disks cloned from pristine project rootfs; first series requires full pristine SHA, reverse accepts the disks after first series while checking their sizes and immutable inputs. Input manifest binds firmware, kernel, guest binaries/sources/seed/ESP and original rootfs; runner-seal binds both arms to bg36/runner-A and runner-B. Scripts check their own setup.sha256. Runtime uses the project firmware/kernel, not BG37; seed creation uses the project's prepare tools, already finished. No benchmark or VM has run in this lab during preparation.
