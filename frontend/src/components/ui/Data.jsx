import clsx from 'clsx'

const tones = {
  green: 'bg-emerald-50 text-emerald-800',
  teal: 'bg-brand-50 text-brand-800',
  amber: 'bg-amber-50 text-amber-900',
  red: 'bg-red-50 text-red-800',
  zinc: 'bg-zinc-100 text-zinc-700',
}

export function Badge({ color, className, ...props }) {
  return <span className={clsx('inline-flex max-w-full items-center rounded-md px-2 py-0.5 text-xs font-medium wrap-anywhere', tones[color] || tones.zinc, className)} {...props} />
}

export function Heading({ level = 1, className, ...props }) {
  const Tag = `h${level}`
  return <Tag className={clsx('font-semibold tracking-tight', level === 1 ? 'text-2xl/8 sm:text-3xl/10' : 'text-xl/7', className)} {...props} />
}

export function Subheading(props) {
  return <h3 className="text-base font-semibold" {...props} />
}

export function Text({ className, ...props }) {
  return <p className={clsx('text-sm/6 text-zinc-600', className)} {...props} />
}

export function Table({ bleed, dense, className, role, tabIndex, 'aria-label': label, ...props }) {
  return (
    <div className={clsx('overflow-x-auto', bleed && '-mx-(--gutter)', className)}
      role={role} tabIndex={tabIndex} aria-label={role ? label : undefined}>
      <table className={clsx('data-table w-full text-left text-sm', dense && 'compact')} aria-label={label} {...props} />
    </div>
  )
}

export function TableHead(props) { return <thead {...props} /> }
export function TableBody(props) { return <tbody {...props} /> }
export function TableRow(props) { return <tr {...props} /> }
export function TableHeader(props) { return <th scope="col" {...props} /> }
export function TableCell(props) { return <td {...props} /> }

export function DescriptionList({ className, ...props }) {
  return <dl className={clsx('grid grid-cols-1 gap-x-6 text-sm sm:grid-cols-[minmax(8rem,1fr)_2fr]', className)} {...props} />
}

export function DescriptionTerm(props) {
  return <dt className="pt-3 text-zinc-600 sm:pb-3" {...props} />
}

export function DescriptionDetails({ className, ...props }) {
  return <dd className={clsx('pb-3 font-medium wrap-anywhere sm:pt-3 sm:text-right', className)} {...props} />
}
