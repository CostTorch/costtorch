import { Link, useLocation } from "react-router-dom";

export function DimensionTabs() {
  const { pathname } = useLocation();
  const history = pathname === "/dimensions/history";
  const drafts = pathname.startsWith("/dimensions/drafts");
  return (
    <nav aria-label="Dimensions" className="flex flex-wrap gap-2">
      {[
        { href: "/dimensions", label: "Published", active: !drafts && !history },
        { href: "/dimensions/drafts", label: "Drafts", active: drafts },
        { href: "/dimensions/history", label: "History", active: history },
      ].map(({ href, label, active: current }) => (
        <Link
          key={href}
          to={href}
          aria-current={current ? "page" : undefined}
          className={`rounded-lg px-4 py-2 text-sm font-medium focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-600 ${current ? "bg-brand-50 text-brand-800 ring-1 ring-brand-200" : "text-zinc-600 hover:bg-zinc-50"}`}
        >
          {label}
        </Link>
      ))}
    </nav>
  );
}
