#!/usr/bin/env bash
# Makes dev/: a configuration that points the agent at the fakes in scripts/fake, a sysfs with five disks and three
# btrfs filesystems, and their mounts. Keeps dev/spindle.db (delete it to start over).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
dev="$root/dev"
mkdir -p "$dev"
rm -rf "$dev/sysfs" "$dev/fake/"*.test
mkdir -p "$dev/sysfs/block" "$dev/fake" "$dev/btrfs-status"
cat > "$dev/devices.map" <<MAP
sda hdd-crc
sdb ssd
sdc hdd
sdd hdd-toshiba
sde hdd-errlog
MAP
for d in sda sdb sdc sdd sde; do mkdir -p "$dev/sysfs/block/$d"; done
mkdir -p "$dev/sysfs/block/sdb/sdb2"
: > "$dev/mounts.map"
fs() { # fsid label mountpoint used member...
  local fsid=$1 label=$2 mnt=$3 used=$4; shift 4
  local dir="$dev/sysfs/fs/btrfs/$fsid" id=1
  mkdir -p "$dir/devices" "$dir/allocation/data" "$dir/allocation/metadata" "$dir/allocation/system"
  echo "$label" > "$dir/label"
  echo "$used" > "$dir/allocation/data/disk_used"; echo 0 > "$dir/allocation/metadata/disk_used"; echo 0 > "$dir/allocation/system/disk_used"
  for m in "$@"; do
    mkdir -p "$dir/devinfo/$id"
    corruption=$([ "$m" = sda ] && echo 3 || echo 0)
    printf 'write_errs 0\nread_errs 0\nflush_errs 0\ncorruption_errs %s\ngeneration_errs 0\n' "$corruption" > "$dir/devinfo/$id/error_stats"
    if [ "$m" = sdb2 ]; then ln -s ../../../../block/sdb/sdb2 "$dir/devices/sdb2"; else ln -s "../../../../block/$m" "$dir/devices/$m"; fi
    id=$((id+1))
  done
  echo "$mnt $fsid" >> "$dev/mounts.map"
}
fs 00000000-0000-4000-8000-000000000001 mirror /srv/mirror 6929357455360 sda sde
fs 00000000-0000-4000-8000-000000000002 archive /srv/archive 29046285565952 sdc sdd
fs 00000000-0000-4000-8000-000000000003 system / 95000000000 sdb2
# mountinfo lines name a member device as the source.
{
  echo "41 1 0:41 / /srv/mirror rw,noatime shared:1 - btrfs /dev/sda rw,subvolid=5,subvol=/"
  echo "42 1 0:42 / /srv/archive rw,noatime shared:1 - btrfs /dev/sdc rw,subvolid=5,subvol=/"
  echo "43 1 0:43 /@root / rw,noatime shared:1 - btrfs /dev/sdb2 rw,subvolid=256,subvol=/@root"
} > "$dev/mountinfo"
cat > "$dev/config.toml" <<CONF
database = "$dev/spindle.db"

[ui]
socket = ""
listen = "127.0.0.1:7390"

[smart]
interval = "1m"

[self_tests]
short = "1h"
long = "1d"
hours = "0-24"

[scrub]
every = "2d"
hours = "0-24"

[paths]
smartctl = "$root/scripts/fake/smartctl"
btrfs = "$root/scripts/fake/btrfs"
sysfs = "$dev/sysfs"
mountinfo = "$dev/mountinfo"
btrfs_status = "$dev/btrfs-status"
CONF
echo "dev/ is ready"
