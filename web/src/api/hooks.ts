import { notifications } from '@mantine/notifications'
import { queryOptions, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useEffect, useSyncExternalStore } from 'react'

import type { EventsParams } from './generated/rpc'
import { rpc, type Connection, type Params, type Result } from './rpc'

export function useConnection(): Connection {
  return useSyncExternalStore(rpc.subscribeState, rpc.getConnection)
}

export const queries = {
  overview: queryOptions({
    queryKey: ['overview'],
    queryFn: () => rpc.call('overview.get'),
  }),
  device: (id: number) =>
    queryOptions({
      queryKey: ['device', id],
      queryFn: () => rpc.call('device.get', { id }),
    }),
  history: (id: number, keys: string[]) =>
    queryOptions({
      queryKey: ['history', id, keys],
      queryFn: () => rpc.call('device.history', { id, keys }),
      enabled: keys.length > 0,
    }),
  filesystem: (id: number) =>
    queryOptions({
      queryKey: ['filesystem', id],
      queryFn: () => rpc.call('filesystem.get', { id }),
    }),
  events: (params: EventsParams) =>
    queryOptions({
      queryKey: ['events', params],
      queryFn: () => rpc.call('events.list', params),
    }),
}

/** The overview, kept current by a subscription: the agent pushes it whenever something changes. Everything else
 * shown is asked for again then too. */
export function useOverview() {
  const client = useQueryClient()
  useEffect(
    () =>
      rpc.subscribe(
        'overview.subscribe',
        (overview) => {
          const previous = client.getQueryData(queries.overview.queryKey)
          client.setQueryData(queries.overview.queryKey, overview)
          if (previous !== undefined) {
            void client.invalidateQueries({
              predicate: (q) => q.queryKey[0] !== 'overview' && q.queryKey[0] !== 'history',
            })
          }
        },
        () => undefined,
      ),
    [client],
  )
  return useQuery(queries.overview)
}

export function useDevice(id: number) {
  return useQuery(queries.device(id))
}

export function useHistory(id: number, keys: string[]) {
  return useQuery(queries.history(id, keys))
}

export function useFilesystem(id: number) {
  return useQuery(queries.filesystem(id))
}

export function useEvents(params: EventsParams) {
  return useQuery(queries.events(params))
}

type Mutating =
  | 'device.acknowledge'
  | 'device.test'
  | 'device.testAbort'
  | 'device.passResume'
  | 'device.forget'
  | 'scrub.start'
  | 'scrub.pause'
  | 'scrub.resume'
  | 'scrub.cancel'

/** A call that changes something: everything shown is refetched after it, and a failure is reported. */
export function useAction<M extends Mutating>(method: M, success?: string) {
  const client = useQueryClient()
  return useMutation<Result<M>, Error, Params<M>>({
    mutationFn: (params) =>
      (rpc.call as (m: M, p: Params<M>) => Promise<Result<M>>)(method, params),
    onSuccess: () => {
      void client.invalidateQueries()
      if (success !== undefined) notifications.show({ message: success, color: 'oxide' })
    },
    onError: (e) => {
      notifications.show({ title: 'That didn’t work', message: e.message, color: 'red' })
    },
  })
}
