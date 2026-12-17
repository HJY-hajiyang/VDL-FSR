import type { Package } from './types'

interface Selection {
  upscaler: string
  generator: string
  generation: string
}

// The core runtime (agility, SDL) is always recommended. Intel XeSS is a
// required runtime (XeSS upscaling / frame generation), and AMD FSR is
// required while FSR upscaling or FSR frame generation is in use.
export function runtimePlan(packages: Package[], selected: Selection, agility = true) {
  const wanted = new Set(agility ? ['agility', 'xess'] : ['xess'])
  if (selected.upscaler !== 'off') wanted.add('fsr')
  if (!['default', 'off'].includes(selected.generation)) wanted.add('fsr')
  const recommended = packages.filter(pkg => wanted.has(pkg.id))
  const optional = packages.filter(pkg => !wanted.has(pkg.id))
  const pending = recommended.filter(pkg => pkg.status !== 'Verified')
  return { recommended, optional, pending, verified: recommended.length - pending.length }
}
