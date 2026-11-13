import { memo, useState } from "react";
import type { PathList } from "../native";

type PathListViewProps = {
  readonly title: string;
  readonly list: PathList;
  readonly total: number;
};

// Lists arrive capped natively (5,000 per list); the remainder is a count. Memoised (its
// props are the scan's own stable arrays) and the <li>s exist only while the <details> is
// open, so progress events during a publish never reconcile thousands of rows.
export const PathListView = memo(function PathListView({ title, list, total }: PathListViewProps) {
  const [open, setOpen] = useState(false);
  if (total === 0) return null;
  return (
    <details className="path-details" onToggle={event => setOpen(event.currentTarget.open)}>
      <summary>{title} ({total.toLocaleString("en-US")})</summary>
      {open ? (
        <ul className="path-details__list">
          {list.paths.map(path => <li key={path}>{path}</li>)}
        </ul>
      ) : null}
      {list.more > 0 ? <p className="setting-hint">and {list.more.toLocaleString("en-US")} more</p> : null}
    </details>
  );
});
