import { Description, Dialog as Modal, DialogBackdrop, DialogPanel, DialogTitle as Title } from '@headlessui/react'
import clsx from 'clsx'

const widths = { sm: 'max-w-sm', md: 'max-w-md', '2xl': 'max-w-2xl' }

export function Dialog({ size, className, children, ...props }) {
  return (
    <Modal className="relative z-50" {...props}>
      <DialogBackdrop className="fixed inset-0 bg-black/50" />
      <div className="fixed inset-0 overflow-y-auto overscroll-contain">
        <div className="flex min-h-full items-center justify-center p-3 sm:p-6">
          <DialogPanel className={clsx('w-full min-w-0 rounded-2xl border border-zinc-200 bg-surface p-4 shadow-xl sm:p-6', widths[size], className)}>
            {children}
          </DialogPanel>
        </div>
      </div>
    </Modal>
  )
}

export function DialogTitle(props) {
  return <Title className="text-lg/6 font-semibold" {...props} />
}

export function DialogDescription(props) {
  return <Description className="mt-2 text-sm/6 text-zinc-600" {...props} />
}

export function DialogBody({ className, ...props }) {
  return <div className={clsx('mt-4', className)} {...props} />
}

export function DialogActions(props) {
  return <div className="mt-5 flex flex-wrap justify-end gap-2" {...props} />
}
