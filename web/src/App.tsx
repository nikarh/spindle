import { Shell } from './components/Shell'
import { useRoute } from './lib/router'
import { Disk } from './screens/Disk'
import { Events } from './screens/Events'
import { Filesystem } from './screens/Filesystem'
import { Overview } from './screens/Overview'
import { Schedule } from './screens/Schedule'

function idOf(params: URLSearchParams): number {
  return Number(params.get('id') ?? '0')
}

export function App() {
  const route = useRoute()
  let screen
  switch (route.screen) {
    case 'disk':
      screen = <Disk key={idOf(route.params)} id={idOf(route.params)} />
      break
    case 'filesystem':
      screen = <Filesystem key={idOf(route.params)} id={idOf(route.params)} />
      break
    case 'schedule':
      screen = <Schedule />
      break
    case 'events':
      screen = <Events />
      break
    case 'overview':
      screen = <Overview />
      break
  }
  return <Shell screen={route.screen}>{screen}</Shell>
}
