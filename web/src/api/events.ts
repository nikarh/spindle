import { useInfiniteQuery, useQueryClient, type InfiniteData } from '@tanstack/react-query'
import { useEffect, useMemo, useRef } from 'react'

import type { Event, EventsPage } from './generated/api'
import type { EventsParams } from './generated/rpc'
import { useOverview } from './hooks'
import { rpc } from './rpc'

type Pages = InfiniteData<EventsPage, string | null>

/** Whether `a` comes before `b` in the list of events: newest first, by time and then by id. */
function before(a: Event, b: Event): boolean {
  return a.ts > b.ts || (a.ts === b.ts && a.id > b.id)
}

/** Events, newest first, a page of `limit` at a time: each page starts where the one before it ended (its cursor),
 * so none is left out or shown twice, however many come meanwhile. Whenever something changes, the events newer than
 * the newest one loaded go on top, and the pages loaded stay as they are; when more came than a page holds, the list
 * starts over. */
export function useEventPages(asked: EventsParams, limit: number) {
  const client = useQueryClient()
  // The same parameters, whether or not they are the same object as at the last render.
  const { deviceId, filesystemId } = asked
  const params = useMemo<EventsParams>(
    () => ({
      ...(deviceId === undefined ? {} : { deviceId }),
      ...(filesystemId === undefined ? {} : { filesystemId }),
    }),
    [deviceId, filesystemId],
  )
  // Not refreshed with the rest of what is shown when something changes (see `useOverview`): every page loaded would
  // be fetched again. New events go on top instead, below.
  const queryKey = useMemo(() => ['eventPages', params, limit] as const, [params, limit])
  const query = useInfiniteQuery({
    queryKey,
    queryFn: ({ pageParam }) =>
      rpc.call('events.list', {
        ...params,
        limit,
        ...(pageParam === null ? {} : { cursor: pageParam }),
      }),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.nextCursor ?? undefined,
  })

  const changed = useOverview().dataUpdatedAt
  const seen = useRef(changed)
  // A change not yet taken in: while a page loads, the pages loaded aren't to be changed, as it adds to them.
  const pending = useRef(false)
  const fetching = query.isFetching
  useEffect(() => {
    if (changed !== seen.current) {
      seen.current = changed
      pending.current = true
    }
    if (!pending.current || fetching) return
    pending.current = false
    const take = (newest: EventsPage) => {
      const pages = client.getQueryData<Pages>(queryKey)
      const first = pages?.pages[0]
      if (pages === undefined || first === undefined) return
      if (client.isFetching({ queryKey }) > 0) {
        // A page started loading meanwhile: once it is in, ask again.
        pending.current = true
        return
      }
      const top = first.events[0]
      const fresh = top === undefined ? newest.events : newest.events.filter((e) => before(e, top))
      if (fresh.length === 0) return
      if (
        top === undefined ||
        (fresh.length === newest.events.length && newest.nextCursor !== null)
      ) {
        // Nothing to put them on, or more came than a page holds: the list starts over.
        void client.resetQueries({ queryKey, exact: true })
        return
      }
      client.setQueryData<Pages>(queryKey, {
        ...pages,
        pages: [{ ...first, events: [...fresh, ...first.events] }, ...pages.pages.slice(1)],
      })
    }
    rpc.call('events.list', { ...params, limit }).then(take, () => {
      // Taken in with the next change.
      pending.current = true
    })
  }, [changed, fetching, client, queryKey, params, limit])

  const events = useMemo(() => query.data?.pages.flatMap((p) => p.events), [query.data])
  return { ...query, events }
}
