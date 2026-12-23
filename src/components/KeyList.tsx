// The row list: manual drag-reorder, or one of two auto-sorts.
import {
  DndContext, KeyboardSensor, PointerSensor, closestCenter, useSensor, useSensors, type DragEndEvent,
} from "@dnd-kit/core";
import {
  SortableContext, arrayMove, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { restrictToVerticalAxis } from "./dndModifiers";
import { CSS } from "@dnd-kit/utilities";
import type { KeyRow as Row, SortMode } from "../lib/ipc";

/** Auto-sorts. "lowestLeft": least left first; rows without a figure last. */
export function sortRows(rows: Row[], mode: SortMode): Row[] {
  if (mode === "manual") return rows;
  const out = [...rows];
  if (mode === "provider") {
    out.sort((a, b) => a.providerName.localeCompare(b.providerName) || a.label.localeCompare(b.label));
  } else {
    const left = (r: Row) => {
      const u = r.usage;
      if (!u || u.left === null || u.leftKind === "none") return Infinity;
      return u.left;
    };
    // Different currencies are compared by face value; low rows always first.
    out.sort((a, b) => Number(!!b.usage?.low) - Number(!!a.usage?.low) || left(a) - left(b) || a.sortOrder - b.sortOrder);
  }
  return out;
}

function GripIcon() {
  return (
    <svg width="10" height="16" viewBox="0 0 10 16" aria-hidden>
      {[3, 8, 13].map((y) => [3, 7].map((x) => <circle key={`${x}${y}`} cx={x} cy={y} r="1.3" fill="currentColor" />))}
    </svg>
  );
}

function SortableItem({ id, render }: { id: number; render: (handle: React.ReactNode) => React.ReactNode }) {
  const { attributes, listeners, setNodeRef, setActivatorNodeRef, transform, transition, isDragging } = useSortable({ id });
  const handle = (
    <button className="grip" ref={setActivatorNodeRef} {...attributes} {...listeners} title="Drag to reorder" aria-label="Drag to reorder">
      <GripIcon />
    </button>
  );
  return (
    <li
      ref={setNodeRef}
      className={isDragging ? "dragging" : undefined}
      style={{ transform: CSS.Translate.toString(transform), transition }}
    >
      {render(handle)}
    </li>
  );
}

export function KeyList({
  rows,
  mode,
  onReorder,
  render,
}: {
  rows: Row[];
  mode: SortMode;
  onReorder: (ids: number[]) => void;
  render: (row: Row, handle: React.ReactNode) => React.ReactNode;
}) {
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );
  const sorted = sortRows(rows, mode);

  if (mode !== "manual") {
    return (
      <ul className="list">
        {sorted.map((r) => (
          <li key={r.id}>{render(r, null)}</li>
        ))}
      </ul>
    );
  }

  function end(e: DragEndEvent) {
    if (!e.over || e.active.id === e.over.id) return;
    const ids = rows.map((r) => r.id);
    onReorder(arrayMove(ids, ids.indexOf(Number(e.active.id)), ids.indexOf(Number(e.over.id))));
  }

  return (
    <DndContext sensors={sensors} collisionDetection={closestCenter} modifiers={[restrictToVerticalAxis]} onDragEnd={end}>
      <SortableContext items={rows.map((r) => r.id)} strategy={verticalListSortingStrategy}>
        <ul className="list">
          {rows.map((r) => (
            <SortableItem key={r.id} id={r.id} render={(h) => render(r, h)} />
          ))}
        </ul>
      </SortableContext>
    </DndContext>
  );
}
