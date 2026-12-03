import { useOverview } from '../api/hooks'
import { Failed, Loading, Section, Table } from '../components/ui'
import { dateTime, hoursWindow, relative, span } from '../lib/format'
import { diskHref, filesystemHref } from '../lib/router'
import { useNow } from '../lib/useNow'
import { plannedWhen, taskLabel } from '../lib/tasks'
import { cx } from '../lib/cx'
import classes from './screens.module.css'

export function Schedule() {
  const overview = useOverview()
  const now = useNow(30_000)
  if (overview.error) return <Failed error={overview.error} />
  if (overview.data === undefined) return <Loading />
  const { schedule, settings, devices } = overview.data
  const names = new Map(devices.map((d) => [d.id, d.name]))
  const every = (s: number | null) => (s === null ? 'never' : `every ${span(s)}`)
  const planned = schedule.toSorted(
    (a, b) => Number(b.running) - Number(a.running) || a.next - b.next,
  )
  return (
    <>
      <Section title="How it runs">
        <div className={cx('panel', classes.block, classes.prose)}>
          <p>
            Every disk is read {every(settings.interval)}; a disk that sleeps is not woken for it.
          </p>
          <p>
            Short self-tests run {every(settings.shortEvery)}, long ones {every(settings.longEvery)}
            , starting {hoursWindow(settings.testHours)}. One long test at a time, and never on a
            disk whose filesystem is being scrubbed.
          </p>
          <p>
            Btrfs filesystems are scrubbed {every(settings.scrubEvery)}, starting{' '}
            {hoursWindow(settings.scrubHours)}, one at a time.
          </p>
          <p>
            A rise of an error counter stays a warning for {span(settings.recent)}, then becomes a
            notice.
          </p>
        </div>
      </Section>
      <Section title="Planned">
        <Table>
          <thead>
            <tr>
              <th>Task</th>
              <th>On</th>
              <th>Next</th>
              <th>Due</th>
              <th>Last</th>
            </tr>
          </thead>
          <tbody>
            {planned.map((p) => {
              const subject = p.deviceId === null ? p.subject : (names.get(p.deviceId) ?? p.subject)
              let link: string | null = null
              if (p.deviceId !== null) link = diskHref(p.deviceId)
              else if (p.filesystemId !== null) link = filesystemHref(p.filesystemId)
              return (
                <tr key={`${p.task}-${String(p.deviceId)}-${String(p.filesystemId)}`}>
                  <td>{taskLabel(p.task)}</td>
                  <td className="mono">
                    {link === null ? (
                      subject
                    ) : (
                      <a className="plain" href={link}>
                        {subject}
                      </a>
                    )}
                  </td>
                  <td className={p.running ? classes.rose : undefined}>{plannedWhen(p, now)}</td>
                  <td>{dateTime(p.due)}</td>
                  <td>{p.last === null ? 'never' : relative(p.last, now)}</td>
                </tr>
              )
            })}
          </tbody>
        </Table>
      </Section>
    </>
  )
}
