import { IconTemperature } from '@tabler/icons-react'

import type { DeviceSummary, FilesystemSummary, Job, Planned } from '../api/generated/api'
import { useOverview } from '../api/hooks'
import { Findings, LevelBadge } from '../components/Status'
import { ByWidth, Empty, Failed, Loading, Rows, ScrubProgress, Section } from '../components/ui'
import { bytes, hours } from '../lib/format'
import { jobProgress } from '../lib/jobs'
import { diskHref, filesystemHref, href } from '../lib/router'
import { useNow } from '../lib/useNow'
import { plannedWhen, scrubLine, taskLabel } from '../lib/tasks'
import { ScrubButton } from './common'
import { RunningNow } from './Running'
import { PlannedRow } from './Schedule'
import { cx } from '../lib/cx'
import classes from './screens.module.css'

function testLine(d: DeviceSummary, job: Job | undefined, now: number): string | null {
  const t = d.test
  if (t === null) return null
  // Asleep, the disk isn't read: what it said last isn't how far the test is.
  if (d.state === 'standby') return `${taskLabel(t.kind)} running; result when the disk wakes`
  // As Running now says it: exact for a slice, an estimate within the disk's steps otherwise.
  const done = job?.percent == null ? '' : `, ${jobProgress(job, now)} done`
  return `${taskLabel(t.kind)} running${done}`
}

function DiskCard({ disk, job, now }: { disk: DeviceSummary; job: Job | undefined; now: number }) {
  const test = testLine(disk, job, now)
  const facts = [
    disk.capacity > 0 ? bytes(disk.capacity) : null,
    disk.rotation === 0 ? 'SSD' : disk.rotation === null ? null : `${String(disk.rotation)} rpm`,
    disk.powerOnHours === null ? null : `${hours(disk.powerOnHours)} on`,
  ].filter((f) => f !== null)
  return (
    <a className={cx(classes.card, 'plain')} href={diskHref(disk.id)}>
      <div className={classes.cardTop}>
        <div className={classes.cardTitle}>
          <span className="mono">{disk.name}</span>
          <span className={classes.cardSub}>{disk.model}</span>
        </div>
        <LevelBadge level={disk.level} />
      </div>
      <div className={classes.cardFacts}>
        {facts.join(' · ')}
        {disk.temperature !== null && (
          <span className={classes.temp}>
            <IconTemperature size={13} />
            {disk.temperature} °C
          </span>
        )}
      </div>
      {disk.filesystems.length > 0 && (
        <div className={classes.cardFacts}>{disk.filesystems.map((f) => f.label).join(', ')}</div>
      )}
      {disk.state === 'standby' && (
        <div className={classes.cardNote}>Asleep: not woken to be read</div>
      )}
      {disk.state === 'error' && <div className={classes.cardNote}>Couldn’t be read</div>}
      {test !== null && <div className={classes.cardNote}>{test}</div>}
      <Findings findings={disk.findings.slice(0, 3)} compact />
    </a>
  )
}

function FilesystemCard({ fs, now }: { fs: FilesystemSummary; now: number }) {
  const running = fs.scrub?.status === 'running'
  return (
    <div className={classes.card}>
      <div className={classes.cardTop}>
        <a className={cx(classes.cardTitle, 'plain')} href={filesystemHref(fs.id)}>
          <span>{fs.label || fs.fsid.slice(0, 8)}</span>
          <span className={cx(classes.cardSub, 'mono')}>{fs.mountpoint || 'not mounted'}</span>
        </a>
        <LevelBadge level={fs.level} />
      </div>
      <div className={classes.cardFacts}>
        {bytes(fs.used)} · {fs.members.map((m) => m.name).join(', ')}
      </div>
      {running && fs.scrub !== null ? (
        <ScrubProgress scrub={fs.scrub} now={now} />
      ) : (
        fs.scrub !== null && <div className={classes.cardFacts}>{scrubLine(fs, now)}</div>
      )}
      <Findings findings={fs.findings.filter((f) => f.level !== 'ok').slice(0, 3)} compact />
      <div className={classes.cardActions}>
        <ScrubButton fs={fs} />
      </div>
    </div>
  )
}

function ComingUp({
  planned,
  now,
  names,
}: {
  planned: Planned[]
  now: number
  names: Map<number, string>
}) {
  const next = planned
    .toSorted((a, b) => Number(b.running) - Number(a.running) || a.next - b.next)
    .slice(0, 6)
  if (next.length === 0) return <Empty>Nothing is scheduled.</Empty>
  const key = (p: Planned) => `${p.task}-${String(p.deviceId)}-${String(p.filesystemId)}`
  return (
    <ByWidth
      phone={
        <Rows bare>
          {next.map((p) => (
            <PlannedRow key={key(p)} p={p} names={names} now={now} full={false} />
          ))}
        </Rows>
      }
      wide={<ComingUpList next={next} now={now} names={names} />}
    />
  )
}

function ComingUpList({
  next,
  now,
  names,
}: {
  next: Planned[]
  now: number
  names: Map<number, string>
}) {
  return (
    <ul className={classes.plan}>
      {next.map((p) => (
        <li key={`${p.task}-${String(p.deviceId)}-${String(p.filesystemId)}`}>
          <span className={classes.planTask}>{taskLabel(p.task)}</span>
          <span className="mono">
            {p.deviceId === null ? p.subject : (names.get(p.deviceId) ?? p.subject)}
          </span>
          <span className={classes.planWhen} data-running={p.running || undefined}>
            {plannedWhen(p, now)}
          </span>
        </li>
      ))}
    </ul>
  )
}

export function Overview() {
  const overview = useOverview()
  const now = useNow(30_000)
  if (overview.error) return <Failed error={overview.error} />
  if (overview.data === undefined) return <Loading />
  const { devices, filesystems, schedule, jobs } = overview.data
  const names = new Map(devices.map((d) => [d.id, d.name]))
  return (
    <>
      <RunningNow jobs={jobs} now={now} />
      <Section title="Disks">
        {devices.length === 0 ? (
          <Empty>No disks found.</Empty>
        ) : (
          <div className={classes.cards}>
            {devices.map((d) => (
              <DiskCard
                key={d.id}
                disk={d}
                job={jobs.find((j) => j.deviceId === d.id && j.kind !== 'pass')}
                now={now}
              />
            ))}
          </div>
        )}
      </Section>
      {filesystems.length > 0 && (
        <Section title="Btrfs filesystems">
          <div className={classes.cards}>
            {filesystems.map((fs) => (
              <FilesystemCard key={fs.id} fs={fs} now={now} />
            ))}
          </div>
        </Section>
      )}
      <Section
        title="Coming up"
        aside={
          <a className="panel-link" href={href('schedule')}>
            Schedule
          </a>
        }
      >
        <div className="panel">
          <ComingUp planned={schedule} now={now} names={names} />
        </div>
      </Section>
    </>
  )
}
