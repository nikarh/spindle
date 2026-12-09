import { Loader } from '@mantine/core'
import { useMediaQuery } from '@mantine/hooks'
import type { ColDef, ICellRendererParams } from 'ag-grid-community'
import { useCallback, useEffect, useMemo, useRef } from 'react'

import type { Event } from '../api/generated/api'
import type { EventsParams } from '../api/generated/rpc'
import { useEventPages } from '../api/events'
import { useOverview } from '../api/hooks'
import { PagedGrid } from '../components/Grid'
import { LevelIcon } from '../components/Status'
import { ByWidth, Empty, Failed, Loading, Row, RowLine, Rows } from '../components/ui'
import { when } from '../lib/format'
import { diskHref, filesystemHref } from '../lib/router'
import { useNow } from '../lib/useNow'
import { cx } from '../lib/cx'
import classes from './screens.module.css'

/** Events a page of the list holds. */
const PAGE = 50
/** Events a page of the grid holds: a tall window shows more. */
const GRID_PAGE = 100

/** Events, newest first, a page at a time: the next one loads as the end of the list comes into view, with a spinner
 * there meanwhile. A disk's and a filesystem's pages show their own; a phone shows every event this way. */
export function EventList({ params, showSubject }: { params: EventsParams; showSubject: boolean }) {
  const now = useNow(60_000)
  const overview = useOverview()
  const events = useEventPages(params, PAGE)
  const end = useRef<HTMLDivElement>(null)
  const { hasNextPage, isFetchingNextPage, fetchNextPage } = events
  useEffect(() => {
    const target = end.current
    if (target === null || !hasNextPage) return undefined
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting) && !isFetchingNextPage) void fetchNextPage()
      },
      { rootMargin: '400px' },
    )
    observer.observe(target)
    return () => {
      observer.disconnect()
    }
  }, [hasNextPage, isFetchingNextPage, fetchNextPage])
  if (events.error) return <Failed error={events.error} />
  if (events.events === undefined) return <Loading />
  const list = events.events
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
      {/* Where the next page comes in: a spinner, as it loads as soon as this comes into view. */}
      {events.hasNextPage && (
        <div ref={end} className={classes.more}>
          <Loader size="xs" color="gray" aria-label="Loading older events" />
        </div>
      )}
    </div>
  )
}

/** What an event is about: a disk or a filesystem, by name, and its page. */
interface Subject {
  name: string
  href: string
  disk: boolean
}

/** Every event, newest first, loaded as it scrolls: a grid whose row opens its disk or filesystem, or on a phone the
 * list. */
export function Events() {
  const phone = useMediaQuery('(max-width: 47.99em)', false, { getInitialValueInEffect: false })
  return phone ? <EventList params={{}} showSubject /> : <EventGrid />
}

function EventGrid() {
  const overview = useOverview()
  const now = useNow(60_000)
  const devices = overview.data?.devices
  const fss = overview.data?.filesystems
  const subjectOf = useCallback(
    (e: Event): Subject | null => {
      if (e.deviceId !== null)
        return {
          name: devices?.find((d) => d.id === e.deviceId)?.name ?? `disk ${String(e.deviceId)}`,
          href: diskHref(e.deviceId),
          disk: true,
        }
      if (e.filesystemId !== null) {
        const fs = fss?.find((f) => f.id === e.filesystemId)
        return {
          name:
            fs === undefined
              ? `filesystem ${String(e.filesystemId)}`
              : fs.label || fs.mountpoint || 'unlabelled',
          href: filesystemHref(e.filesystemId),
          disk: false,
        }
      }
      return null
    },
    [devices, fss],
  )
  const columns = useMemo<ColDef<Event>[]>(
    () => [
      {
        headerName: '',
        field: 'level',
        width: 44,
        resizable: false,
        cellClass: classes.eventLevel ?? '',
        cellRenderer: (p: ICellRendererParams<Event>) =>
          p.data === undefined ? null : <LevelIcon level={p.data.level} />,
      },
      {
        headerName: 'When',
        field: 'ts',
        width: 160,
        valueFormatter: (p) => (p.data === undefined ? '' : when(p.data.ts, now)),
        tooltip: (p) => (p.data === undefined ? '' : new Date(p.data.ts * 1000).toLocaleString()),
      },
      {
        headerName: 'On',
        colId: 'subject',
        width: 130,
        valueGetter: (p) => (p.data === undefined ? '' : (subjectOf(p.data)?.name ?? '')),
        cellClass: (p) => (p.data !== undefined && subjectOf(p.data)?.disk === true ? 'mono' : ''),
      },
      {
        headerName: 'What happened',
        field: 'message',
        flex: 1,
        minWidth: 320,
        tooltip: (p) => p.data?.message,
        cellRenderer: (p: ICellRendererParams<Event>) =>
          p.data === undefined ? null : (
            <>
              {p.data.message}
              {p.data.imported && <span className={classes.eventImported}> · from Scrutiny</span>}
            </>
          ),
      },
    ],
    [now, subjectOf],
  )
  const events = useEventPages({}, GRID_PAGE)
  return (
    <div className="fill">
      <PagedGrid<Event>
        columns={columns}
        rows={events.events}
        error={events.error}
        more={events.hasNextPage}
        loadingMore={events.isFetchingNextPage}
        moreFailed={events.isFetchNextPageError}
        onEnd={() => void events.fetchNextPage()}
        onRetry={() => void events.refetch()}
        getRowId={(e) => String(e.id)}
        empty={{
          title: 'Nothing has happened yet',
          hint: 'Readings that changed, self-tests and scrubs show up here as they happen.',
        }}
        clickable={(e) => subjectOf(e) !== null}
        onRowClick={(e) => {
          const subject = subjectOf(e)
          if (subject !== null) window.location.hash = subject.href
        }}
      />
    </div>
  )
}
