import { Field as Group, Input as TextInput, Label as Caption, Select as Options, Textarea as Multiline } from '@headlessui/react'
import clsx from 'clsx'
import { Link } from 'react-router-dom'

export function Button({ href, target, plain, outline, color, className, ...props }) {
  const variant = plain ? 'quiet' : outline ? 'outline' : color === 'red' ? 'danger' : 'primary'
  const classes = clsx('action', `action-${variant}`, className)
  // SSO must reach the server, not the client-side router.
  if (href && (target || !href.startsWith('/'))) return <a href={href} target={target} className={classes} {...props} />
  if (href) return <Link to={href} className={classes} {...props} />
  return <button type="button" className={classes} {...props} />
}

export function Field({ className, ...props }) {
  return <Group className={clsx('min-w-0', className)} {...props} />
}

export function Label({ className, ...props }) {
  return <Caption data-slot="label" className={clsx('block text-sm font-medium', className)} {...props} />
}

export function Input({ className, ...props }) {
  return <TextInput data-slot="control" className={clsx('control', className)} {...props} />
}

export function Select({ className, ...props }) {
  return <Options data-slot="control" className={clsx('control', className)} {...props} />
}

export function Textarea({ className, ...props }) {
  return <Multiline data-slot="control" className={clsx('control', className)} {...props} />
}

export function Checkbox({ onChange, ...props }) {
  return <input type="checkbox" className="size-4 shrink-0 accent-brand-700" onChange={event => onChange(event.target.checked)} {...props} />
}
