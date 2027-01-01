import { Dialog, DialogBackdrop, DialogPanel, DialogTitle } from '@headlessui/react'
import { useEffect, useState } from 'react'

export function PageLayout({ navbar, sidebar, children, footer }) {
  const [open, setOpen] = useState(false)
  useEffect(() => {
    const desktop = window.matchMedia('(min-width: 64rem)')
    const close = () => { if (desktop.matches) setOpen(false) }
    desktop.addEventListener('change', close)
    return () => desktop.removeEventListener('change', close)
  }, [])

  return (
    <div className="app-layout min-h-dvh overflow-x-hidden lg:pl-56">
      <a href="#main-content" className="skip-link">Skip to content</a>
      <aside className="fixed inset-y-0 left-0 hidden w-56 lg:block">{sidebar}</aside>
      <header className="flex items-center gap-2 border-b border-zinc-200 bg-surface px-3 py-2 lg:hidden">
        <button type="button" className="action action-quiet" aria-label="Open navigation" aria-expanded={open} onClick={() => setOpen(true)}>
          <svg aria-hidden="true" viewBox="0 0 20 20" className="size-5" stroke="currentColor" strokeWidth="1.6"><path d="M2 5h16M2 10h16M2 15h16" /></svg>
        </button>
        {navbar}
      </header>
      <Dialog open={open} onClose={setOpen} className="relative z-50">
        <DialogBackdrop className="fixed inset-0 bg-black/50" />
        <DialogPanel className="fixed inset-y-0 left-0 w-80 max-w-full">
          <DialogTitle className="sr-only">Navigation</DialogTitle>
          <button type="button" aria-label="Close navigation" className="absolute top-3 right-2 grid size-11 place-items-center rounded-lg text-2xl text-white hover:bg-white/10" onClick={() => setOpen(false)}>×</button>
          {sidebar}
        </DialogPanel>
      </Dialog>
      <div className="mx-auto flex min-h-dvh max-w-[112rem] flex-col gap-10 px-4 py-5 sm:px-7 lg:px-10 lg:py-7">
        <main id="main-content" className="min-w-0 flex-1 focus:outline-none" tabIndex={-1}>{children}</main>
        <footer>{footer}</footer>
      </div>
    </div>
  )
}
