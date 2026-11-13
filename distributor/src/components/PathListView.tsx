import type { PathList } from "../native";

type PathListViewProps = {
  readonly title: string;
  readonly list: PathList;
  readonly total: number;
};

// Lists arrive capped natively (5,000 per list); the remainder is a count.
export function PathListView({ title, list, total }: PathListViewProps) {
  if (total === 0) return null;
  return (
    <details className="path-details">
      <summary>{title} ({total.toLocaleString("en-US")})</summary>
      <ul className="path-details__list">
        {list.paths.map(path => <li key={path}>{path}</li>)}
      </ul>
      {list.more > 0 ? <p className="setting-hint">and {list.more.toLocaleString("en-US")} more</p> : null}
    </details>
  );
}
