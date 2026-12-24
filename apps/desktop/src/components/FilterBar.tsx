// Above the list (R13): the categories to pick from, and what else is filtered
// by.

import { emptyFilter, isFilterActive, type Category, type FilterState, type ScopeSummary } from "../lib/api";
import { filterTags } from "../lib/filterTags";
import Icon from "./Icon";

export function CategoryChips({
  filter,
  categories,
  onChange,
}: {
  filter: FilterState;
  categories: Category[];
  onChange: (filter: FilterState) => void;
}) {
  const chip = (id: string, name: string, on: boolean, patch: Partial<FilterState>) => (
    <button key={id} type="button" className={`chip${on ? " on" : ""}`} aria-pressed={on} onClick={() => onChange({ ...filter, ...patch })}>
      {name}
    </button>
  );
  const picked = filter.categories;
  return (
    <div className="chips" role="group" aria-label="Categories">
      {chip("all", "All", picked.length === 0 && filter.isLoop !== true, {
        categories: [],
        isLoop: filter.isLoop === true ? null : filter.isLoop,
      })}
      {chip("loops", "Loops", filter.isLoop === true, { isLoop: filter.isLoop === true ? null : true })}
      <span className="chip-divider" />
      {categories.map(({ id, name }) => {
        const on = picked.includes(id);
        // "Loop" is for breaks and mixed phrases; the chip before is every loop.
        return chip(`category-${id}`, id === "loop" ? "Mixed loops" : name, on, { categories: on ? picked.filter((x) => x !== id) : [...picked, id] });
      })}
    </div>
  );
}

export function ActiveFilters({
  filter,
  summary,
  onChange,
  onEdit,
}: {
  filter: FilterState;
  summary: ScopeSummary | null;
  onChange: (filter: FilterState) => void;
  /** Opens the Filters panel. */
  onEdit: () => void;
}) {
  return (
    <>
      {filterTags(filter).map(({ label, clear }) => (
        <span key={label} className="filter-tag">
          <button type="button" title="Change in Filters" onClick={onEdit}>
            {label}
          </button>
          <button type="button" aria-label={`Remove ${label}`} onClick={() => onChange({ ...filter, ...clear })}>
            <Icon name="close" size={12} />
          </button>
        </span>
      ))}
      {(isFilterActive(filter) || filter.showMissing) && (
        <button type="button" className="quiet" onClick={() => onChange(emptyFilter)}>
          Clear filters
        </button>
      )}
      <span className="summary" aria-live="polite">
        {summary && summary.analyzed < summary.total
          ? `${summary.analyzed.toLocaleString("en-US")} of ${summary.total.toLocaleString("en-US")} analyzed here`
          : ""}
      </span>
    </>
  );
}
