import { Button } from '@mantine/core'
import { useInfiniteQuery } from '@tanstack/react-query'

import type { Event } from '../api/generated/api'
import type { EventsParams } from '../api/generated/rpc'
import { useOverview } from '../api/hooks'
import { rpc } from '../api/rpc'
import { LevelIcon } from '../components/Status'
import { ByWidth, Empty, Failed, Loading, Row, RowLine, Rows, Section } from '../components/ui'
import { when } from '../lib/format'
import { diskHref, filesystemHref } from '../lib/router'
import { useNow } from '../lib/useNow'
import { cx } from '../lib/cx'
import classes from './screens.module.css'

const PAGE = 50

/** Events, newest first, a page at a time. */
export function EventList({ params, showSubject }: { params: EventsParams; showSubject: boolean }) {
  const now = useNow(60_000)
  const overview = useOverview()
  const events = useInfiniteQuery({
    queryKey: ['events', params],
    queryFn: ({ pageParam }) =>
      rpc.call('events.list', {
        ...params,
        limit: PAGE,
        ...(pageParam === null ? {} : { before: pageParam }),
      }),
    initialPageParam: null as number | null,
    getNextPageParam: (last: Event[]) =>
      last.length < PAGE ? undefined : (last.at(-1)?.id ?? undefined),
  })
  if (events.error) return <Failed error={events.error} />
  if (events.data === undefined) return <Loading />
  const list = events.data.pages.flat()
  if (list.length === 0) return <Empty>Nothing has happened yet.</Empty>
  const disks = new Map(overview.data?.devices.map((d) => [d.id, d.name]))
  const filesystems = new Map(
    overview.data?.filesystems.map((f) => [f.id, f.label || f.mountpoint]),
  )
  const subjectOf = (e: Event): { name: string; href: string } | null => {
    if (!showSubject) return null
    if (e.deviceId !== null)
      return {
        name: disks.get(e.deviceId) ?? `disk ${String(e.deviceId)}`,
        href: diskHref(e.deviceId),
      }
    if (e.filesystemId !== null)
      return {
        name: filesystems.get(e.filesystemId) ?? `filesystem ${String(e.filesystemId)}`,
        href: filesystemHref(e.filesystemId),
      }
    return null
  }
  // On a phone: what happened and when on a line, the disk or filesystem first; the row opens it.
  const phone = (
    <Rows bare>
      {list.map((e) => {
        const subject = subjectOf(e)
        return (
          <Row
            key={e.id}
            href={subject?.href}
            icon={<LevelIcon level={e.level} />}
            title={
              <>
                {subject !== null && (
                  <span className={cx(classes.eventSubject, 'mono')}>{subject.name} </span>
                )}
                <span className={classes.eventMessage}>{e.message}</span>
              </>
            }
            value={<span className={classes.eventTime}>{when(e.ts, now)}</span>}
          >
            {e.imported && <RowLine>From Scrutiny</RowLine>}
          </Row>
        )
      })}
    </Rows>
  )
  return (
    <div className="panel">
      <ByWidth
        phone={phone}
        wide={
          <ul className={classes.events}>
            {list.map((e) => (
              <li key={e.id}>
                <LevelIcon level={e.level} />
                <div>
                  {showSubject && e.deviceId !== null && (
                    <a
                      className={cx(classes.eventSubject, 'plain', 'mono')}
                      href={diskHref(e.deviceId)}
                    >
                      {disks.get(e.deviceId) ?? `disk ${String(e.deviceId)}`}
                    </a>
                  )}
                  {showSubject && e.deviceId === null && e.filesystemId !== null && (
                    <a
                      className={cx(classes.eventSubject, 'plain')}
                      href={filesystemHref(e.filesystemId)}
                    >
                      {filesystems.get(e.filesystemId) ?? `filesystem ${String(e.filesystemId)}`}
                    </a>
                  )}
                  {showSubject && (e.deviceId !== null || e.filesystemId !== null) && ' '}
                  {e.message}
                  {e.imported && <span className={classes.eventImported}> · from Scrutiny</span>}
                </div>
                <span className={classes.eventTime}>{when(e.ts, now)}</span>
              </li>
            ))}
          </ul>
        }
      />
      {events.hasNextPage && (
        <div style={{ padding: 12, textAlign: 'center' }}>
          <Button
            size="xs"
            variant="default"
            loading={events.isFetchingNextPage}
            onClick={() => {
              void events.fetchNextPage()
            }}
          >
            Older
          </Button>
        </div>
      )}
    </div>
  )
}

export function Events() {
  return (
    <Section title="Events">
      <EventList params={{}} showSubject />
    </Section>
  )
}
