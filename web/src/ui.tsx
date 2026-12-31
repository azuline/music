// The controls that the interface is made of. Each one is a component of React Aria, which gives
// it its keyboard, its focus, and its name for a screen reader, and is styled here with the
// utilities of Tailwind. The layouts compose these, and style a control of their own only where it
// is one of a kind.
//
// A control takes a `className` only to be placed (a margin, a share of a flex row): its look is
// chosen with its own props, so that two classes never compete for one property.

import { clsx } from "clsx";
import { type ReactNode, type Ref, useRef, useState, useSyncExternalStore } from "react";
import { useFocusRing, useMove } from "react-aria";
import {
  Button as AriaButton,
  type ButtonProps as AriaButtonProps,
  Dialog,
  Header,
  Heading,
  Input,
  Menu,
  MenuItem,
  MenuSection,
  Modal,
  ModalOverlay,
  NumberField,
  Popover,
  SearchField,
  Separator,
  Slider,
  SliderThumb,
  SliderTrack,
  Text,
  TextField,
  ToggleButton as AriaToggleButton,
  type ToggleButtonProps as AriaToggleButtonProps,
  Tooltip,
  TooltipTrigger,
} from "react-aria-components";

export const cx = clsx;

/** The ring of the control that the keyboard is on. */
export const focusRing = "outline-0 outline-white -outline-offset-2 data-focus-visible:outline-2";

/** How a control answers the pointer: its colors ease, and it gives a little under a press. */
const RESPONSIVE = "transition-[background-color,border-color,color,opacity,scale] duration-150 ease-out data-pressed:scale-[0.96] data-pressed:duration-75";

/** The surface of what opens over the layout: a menu, a popover, a dialog. Its edge is lit, so that it stands off the black. */
export const POPOVER = "bg-popover shadow-popover inset-ring inset-ring-white/8";

/** How a popover arrives and leaves. Where it is placed gives it the corner that it grows out of. */
export const POPOVER_MOTION = "data-entering:animate-pop data-exiting:animate-pop-out";

/** The surface of what floats over the layout for good. What scrolls under it does not show through. */
export const DOCK = "bg-dock shadow-dock";

// Icons.

/** A rectangle with round corners, as a path. */
const bar = (x: number, y: number, w: number, h: number, r = Math.min(w, h) / 2): string =>
  `M${x + r} ${y}h${w - 2 * r}a${r} ${r} 0 0 1 ${r} ${r}v${h - 2 * r}a${r} ${r} 0 0 1-${r} ${r}h-${w - 2 * r}a${r} ${r} 0 0 1-${r}-${r}v-${h - 2 * r}a${r} ${r} 0 0 1 ${r}-${r}z`;

/** A triangle with round corners that points to the end of the line, or to its start, from `x`. */
const wedge = (x: number, w: number, h: number, back = false): string => {
  const corners: [number, number][] = [
    [x, 8 - h / 2],
    [x + (back ? -w : w), 8],
    [x, 8 + h / 2],
  ];
  const r = w * 0.2;
  // Each corner is cut at `r` from its point, and the cut is a curve through the point.
  const towards = ([ax, ay]: [number, number], [bx, by]: [number, number]): string => {
    const length = Math.hypot(bx - ax, by - ay);
    return `${(ax + ((bx - ax) * r) / length).toFixed(2)} ${(ay + ((by - ay) * r) / length).toFixed(2)}`;
  };
  return corners
    .map((corner, i) => {
      const before = corners[(i + 2) % 3] ?? corner;
      const after = corners[(i + 1) % 3] ?? corner;
      return `${i ? "L" : "M"}${towards(corner, before)}Q${corner[0]} ${corner[1]} ${towards(corner, after)}`;
    })
    .join("") + "z";
};

// The glyphs are heavy and round, after Poweramp's.
const PATHS = {
  play: wedge(3.8, 9.4, 10.8),
  pause: bar(2.9, 2, 3.9, 12) + bar(9.2, 2, 3.9, 12),
  next: wedge(1.4, 6.9, 8.6) + wedge(8, 6.9, 8.6),
  previous: wedge(14.6, 6.9, 8.6, true) + wedge(8, 6.9, 8.6, true),
  // Further than the next track and the previous one: a jump in the track.
  forward: wedge(0.7, 4.9, 6.9) + wedge(5.55, 4.9, 6.9) + wedge(10.4, 4.9, 6.9),
  back: wedge(15.3, 4.9, 6.9, true) + wedge(10.45, 4.9, 6.9, true) + wedge(5.6, 4.9, 6.9, true),
  heart: "M8 14S1.5 10 1.5 5.6A3.4 3.4 0 0 1 8 4.2a3.4 3.4 0 0 1 6.5 1.4C14.5 10 8 14 8 14z",
  more: "M3 6.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zm5 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zm5 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z",
  moreVertical: "M8 1.6a1.4 1.4 0 1 1 0 2.8 1.4 1.4 0 0 1 0-2.8zm0 5a1.4 1.4 0 1 1 0 2.8 1.4 1.4 0 0 1 0-2.8zm0 5a1.4 1.4 0 1 1 0 2.8 1.4 1.4 0 0 1 0-2.8z",
  search: "M6.8 1a5.8 5.8 0 0 1 4.8 9.1l3.2 3.2-1.9 1.9-3.2-3.2A5.8 5.8 0 1 1 6.8 1zm0 2.4a3.4 3.4 0 1 0 0 6.8 3.4 3.4 0 0 0 0-6.8z",
  // The way up to the screen that this one was opened from.
  upward: "M9.3.5l5.1 5.9h-3.2v9.1H3.7v-3.4h4.1V6.4H4.5z",
  // The tabs of the dock of the phone.
  grid: bar(1.5, 1.5, 6, 6, 1.5) + bar(8.5, 1.5, 6, 6, 1.5) + bar(1.5, 8.5, 6, 6, 1.5) + bar(8.5, 8.5, 6, 6, 1.5),
  stack: bar(1.4, 1.55, 13.2, 3.6) + bar(1.4, 6.2, 13.2, 3.6) + bar(1.4, 10.85, 13.2, 3.6),
  left: "M10.5 2 4.5 8l6 6 1.1-1.1L6.7 8l4.9-4.9z",
  right: "M5.5 2l6 6-6 6-1.1-1.1L9.3 8 4.4 3.1z",
  down: "M2 5.5l6 6 6-6-1.1-1.1L8 9.3 3.1 4.4z",
  shuffle: "M11 2l3 2.5L11 7V5.3H9.6L4.8 12H2v-1.6h2L8.8 3.7H11zM2 3.7h2.8l1.5 2.1-1 1.4-1.3-1.9H2zm9 5.3l3 2.5-3 2.5v-1.7H8.8L7.6 10.6l1-1.4 1 1.5H11z",
  repeat: "M11 1.5l3 2.5-3 2.5V4.8H4.6v3H3V3.2h8zM5 14.5 2 12l3-2.5v1.7h6.4v-3H13v4.6H5z",
  plus: "M7.2 2h1.6v5.2H14v1.6H8.8V14H7.2V8.8H2V7.2h5.2z",
  check: "M6.3 12.6 2 8.3l1.2-1.2 3.1 3.1 6.5-6.5L14 4.9z",
  star: "M8 1.3l2 4.3 4.7.6-3.5 3.2.9 4.7L8 11.8l-4.1 2.3.9-4.7L1.3 6.2 6 5.6z",
  // To the top of a list.
  top: "M8 1.8l5 5-1.2 1.2L8 4.2 4.2 8 3 6.8zm0 6l5 5-1.2 1.2L8 10.2 4.2 14 3 12.8z",
  up: "M8 3.5l5 5.6-1.2 1L8 5.9 4.2 10.1 3 9.1z",
  sync: "M8 2a6 6 0 0 1 5.7 4.2l-1.5.5A4.4 4.4 0 0 0 4.6 5.2L6.4 7H2V2.6l1.5 1.5A6 6 0 0 1 8 2zm6 7v4.4l-1.5-1.5A6 6 0 0 1 2.3 9.8l1.5-.5a4.4 4.4 0 0 0 7.6 1.5L9.6 9z",
  library: "M2 2h2v12H2zm3.5 0h2v12h-2zm4 .6 1.9-.5 3 11.3-1.9.5z",
  columns: "M2 2.5h3.2v11H2zm4.4 0h3.2v11H6.4zm4.4 0H14v11h-3.2z",
  disc: "M8 1.5a6.5 6.5 0 1 1 0 13 6.5 6.5 0 0 1 0-13zm0 4.7a1.8 1.8 0 1 0 0 3.6 1.8 1.8 0 0 0 0-3.6z",
  note: "M6 2.5 13 1v9.5a2.3 2.3 0 1 1-1.5-2.2V4.3L7.5 5.2v6.6A2.3 2.3 0 1 1 6 9.6z",
  person: "M8 1.8a3 3 0 1 1 0 6 3 3 0 0 1 0-6zM2.5 14c0-3 2.4-4.8 5.5-4.8s5.5 1.8 5.5 4.8z",
  tag: "M2 2h5.6l6.6 6.6-5.6 5.6L2 7.6zm3 1.9a1.1 1.1 0 1 0 0 2.2 1.1 1.1 0 0 0 0-2.2z",
  // A barcode: a label has a number for each of its releases.
  barcode: bar(1.5, 3, 1.6, 10, 0.4) + bar(4.2, 3, 2.6, 10, 0.4) + bar(7.9, 3, 1, 10, 0.4) + bar(10, 3, 1.6, 10, 0.4) + bar(12.7, 3, 1.8, 10, 0.4),
  list: "M2 3h1.8v1.8H2zm3.4.1H14v1.6H5.4zM2 7.1h1.8v1.8H2zm3.4.1H14v1.6H5.4zM2 11.2h1.8V13H2zm3.4.1H14v1.6H5.4z",
  close: "M3.6 2.5 8 6.9l4.4-4.4 1.1 1.1L9.1 8l4.4 4.4-1.1 1.1L8 9.1l-4.4 4.4-1.1-1.1L6.9 8 2.5 3.6z",
  // The bars of a meter: the track that is playing.
  playing: "M2 6h2.4v8H2zm4.8-4h2.4v12H6.8zm4.8 6H14v6h-2.4z",
};

export type IconName = keyof typeof PATHS;

export function Icon({ name, className = "size-3.5" }: { name: IconName; className?: string }) {
  return (
    <svg viewBox="0 0 16 16" aria-hidden="true" className={cx("block shrink-0 fill-current", className)}>
      <path d={PATHS[name]} />
    </svg>
  );
}

/** A cover art, or the disc that stands for a missing one. `className` gives its size and its corners. */
export function Cover({ src, className }: { src: string | null; className: string }) {
  if (!src) {
    return (
      <span className={cx("grid shrink-0 place-items-center bg-raised text-faint", className)}>
        <Icon name="disc" className="size-1/2" />
      </span>
    );
  }
  return <img src={src} alt="" loading="lazy" decoding="async" className={cx("block shrink-0 bg-raised object-cover", className)} />;
}

// Buttons.

type Size = "sm" | "md" | "lg";

const PILL = "inline-flex shrink-0 cursor-default items-center justify-center gap-1.5 rounded-full border whitespace-nowrap data-disabled:opacity-40";
const PILL_SIZES: Record<Size, string> = {
  sm: "h-6 px-2.5 font-medium phone:h-[31px] phone:px-3.5 phone:text-3xs",
  md: "h-6.5 px-3 font-medium phone:h-[31px] phone:px-4",
  // The phone, whose buttons are pills of one height, as wide as a thumb.
  lg: "h-[31px] min-w-[46.5px] px-3.5 text-3xs",
};
const ROUND_SIZES: Record<Size, string> = { sm: "size-6", md: "size-6.5", lg: "h-[31px] w-[46.5px]" };
const PILL_ICONS: Record<Size, string> = { sm: "size-3", md: "size-3", lg: "size-5 stroke-current stroke-[0.8] [stroke-linejoin:round]" };
const TONES = {
  outline: "border-outline data-hovered:bg-selected data-pressed:bg-pressed",
  // What a dialog or a screen is for.
  solid: "border-white bg-white text-black outline-offset-2! data-hovered:bg-neutral-300 data-pressed:bg-neutral-400",
  // Among the controls of the player, which have no outlines.
  quiet: "border-transparent bg-white/7 text-faint data-hovered:bg-white/12 data-pressed:bg-pressed",
} as const;
const SELECTED_TONES = {
  outline: "text-soft data-selected:border-transparent data-selected:bg-white/20 data-selected:text-white data-selected:data-hovered:bg-white/25",
  quiet: "data-selected:text-white",
} as const;

interface PillProps {
  size?: Size;
  /** The icon before the label. Without a label, the button is a circle, and needs an `aria-label`. */
  icon?: IconName;
  className?: string;
  children?: ReactNode;
}

function pill(size: Size, round: boolean): string {
  return cx(PILL, RESPONSIVE, focusRing, round ? ROUND_SIZES[size] : PILL_SIZES[size]);
}

/** A button with a label, or with an icon alone. */
export function Button({ size = "md", tone = "outline", icon, className, children, ...props }: PillProps & { tone?: keyof typeof TONES } & Omit<AriaButtonProps, "className" | "children" | "style">) {
  return (
    <AriaButton {...props} className={cx(pill(size, children === undefined), TONES[tone], className)}>
      {icon && <Icon name={icon} className={PILL_ICONS[size]} />}
      {children}
    </AriaButton>
  );
}

/** A button that is on or off. */
export function ToggleButton({ size = "md", tone = "outline", icon, className, children, ...props }: PillProps & { tone?: keyof typeof SELECTED_TONES } & Omit<AriaToggleButtonProps, "className" | "children" | "style">) {
  return (
    <AriaToggleButton {...props} className={cx(pill(size, children === undefined), TONES[tone], SELECTED_TONES[tone], className)}>
      {icon && <Icon name={icon} className={PILL_ICONS[size]} />}
      {children}
    </AriaToggleButton>
  );
}

const ICON_BUTTON = RESPONSIVE + " grid shrink-0 cursor-default place-items-center rounded-full data-hovered:bg-selected data-pressed:bg-pressed data-disabled:opacity-40";
const ICON_BUTTON_SIZES: Record<Size, [button: string, icon: string]> = {
  sm: ["size-5.5", "size-3"],
  md: ["size-6.5", "size-4"],
  lg: ["size-[35px]", "size-[17px]"],
};

interface IconButtonProps {
  icon: IconName;
  /** What the button does, which is all that a screen reader has of it. */
  label: string;
  size?: Size;
  /** Whether the button has the outline of the pills that it is next to. */
  outlined?: boolean;
  className?: string;
}

/** Names a control that shows no text, when the pointer rests on it or the keyboard reaches it. A touch does not show it. */
export function Hint({ label, children }: { label: string; children: ReactNode }) {
  return (
    <TooltipTrigger delay={700} closeDelay={0}>
      {children}
      <Tooltip
        offset={6}
        className={cx(
          "pointer-events-none rounded-md bg-raised px-1.75 py-0.5 text-2xs font-medium whitespace-nowrap text-soft shadow-popover inset-ring inset-ring-white/10",
          "data-entering:animate-fade data-exiting:animate-fade-out",
        )}
      >
        {label}
      </Tooltip>
    </TooltipTrigger>
  );
}

/** A button that is only an icon. */
export function IconButton({ icon, label, size = "md", outlined, className, ...props }: IconButtonProps & Omit<AriaButtonProps, "className" | "children" | "style" | "aria-label">) {
  const [button, glyph] = ICON_BUTTON_SIZES[size];
  return (
    <Hint label={label}>
      <AriaButton {...props} aria-label={label} className={cx(ICON_BUTTON, focusRing, button, outlined ? "border border-outline" : "text-soft data-hovered:text-white", className)}>
        <Icon name={icon} className={glyph} />
      </AriaButton>
    </Hint>
  );
}

/** A button that is only an icon, and is on or off: it is bright when it is on. */
export function IconToggleButton({ icon, label, size = "md", className, ...props }: IconButtonProps & Omit<AriaToggleButtonProps, "className" | "children" | "style" | "aria-label">) {
  const [button, glyph] = ICON_BUTTON_SIZES[size];
  return (
    <Hint label={label}>
      <AriaToggleButton {...props} aria-label={label} className={cx(ICON_BUTTON, focusRing, button, "text-faint data-hovered:text-soft data-selected:text-white", className)}>
        <Icon name={icon} className={glyph} />
      </AriaToggleButton>
    </Hint>
  );
}

// Fields.

const FIELDS = {
  // A line in a toolbar of the desktop.
  compact: {
    field: "h-6.5 gap-1 rounded-full border border-white/20 pr-1 pl-2.5 transition-colors duration-150 hover:border-white/45 focus-within:border-white focus-within:bg-white/5",
    clear: "size-4.5",
    icon: "size-2.5",
  },
  // The field of a screen of the phone, as high as its buttons. The browser of an iPhone, the only
  // one that knows of `-webkit-touch-callout`, zooms in on a field whose text is smaller than 16px.
  large: {
    field: "h-[31px] gap-2 rounded-full bg-white/8 pr-0.5 pl-3.5 text-xs supports-[-webkit-touch-callout:none]:text-lg inset-ring inset-ring-transparent transition-shadow duration-150 focus-within:inset-ring-white/35",
    clear: "size-6.5",
    icon: "size-2.75",
  },
} as const;

/** A field that filters a list as it is typed in. */
export function SearchInput(props: {
  label: string;
  placeholder?: string;
  value: string;
  onChange: (value: string) => void;
  variant?: keyof typeof FIELDS;
  className?: string;
  inputRef?: Ref<HTMLInputElement>;
}) {
  const styles = FIELDS[props.variant ?? "compact"];
  return (
    <SearchField
      aria-label={props.label}
      value={props.value}
      onChange={props.onChange}
      className={cx("group flex min-w-0 items-center", styles.field, props.className)}
    >
      <Input
        ref={props.inputRef}
        placeholder={props.placeholder ?? props.label}
        className="min-w-0 flex-1 bg-transparent outline-0 select-text placeholder:text-faint [&::-webkit-search-cancel-button]:hidden"
      />
      <AriaButton
        aria-label="Clear"
        className={cx("grid shrink-0 place-items-center rounded-full text-dim transition-colors duration-150 group-data-empty:invisible data-hovered:bg-selected data-hovered:text-white data-pressed:bg-pressed", focusRing, styles.clear)}
      >
        <Icon name="close" className={styles.icon} />
      </AriaButton>
    </SearchField>
  );
}

const SLIDERS = {
  // The position in the track: a pill that slides in a groove, which has no played part.
  groove: { slider: "h-5", track: "mx-[9px]", rail: "-inset-x-[9px] h-[10.5px] bg-white/7", fill: null, thumb: "h-[8.5px] w-4 bg-neutral-500 data-dragging:bg-neutral-300" },
  volume: { slider: "h-5", track: "", rail: "h-1 bg-white/12", fill: "bg-dim group-data-hovered:bg-white", thumb: "size-2.5 bg-white shadow-dock" },
} as const;

/** A level that is dragged, or moved with the arrow keys: the played part of a track, the volume. */
export function LevelSlider(props: {
  label: string;
  value: number;
  max: number;
  step?: number;
  onChange: (value: number) => void;
  /** How a screen reader says the value. */
  format?: Intl.NumberFormatOptions;
  variant: keyof typeof SLIDERS;
  className?: string;
}) {
  const styles = SLIDERS[props.variant];
  // A slider needs a range, and a track that is not loaded has none.
  const max = props.max > 0 ? props.max : 1;
  return (
    <Slider
      aria-label={props.label}
      value={Math.min(Math.max(props.value, 0), max)}
      minValue={0}
      maxValue={max}
      step={props.step ?? 1}
      onChange={props.onChange}
      formatOptions={props.format}
      className={cx("touch-none", styles.slider, props.className)}
    >
      <SliderTrack className={cx("group relative h-full cursor-pointer", styles.track)}>
        {({ state }) => (
          <>
            <div className={cx("absolute top-1/2 -translate-y-1/2 rounded-full", styles.rail, styles.fill === null || "inset-x-0")} />
            {styles.fill !== null && (
              <div
                className={cx("absolute left-0 top-1/2 -translate-y-1/2 rounded-full transition-colors duration-150", styles.rail, styles.fill)}
                style={{ width: `${state.getThumbPercent(0) * 100}%` }}
              />
            )}
            <SliderThumb className={cx("top-1/2 rounded-full outline-0 outline-offset-2 outline-white transition-[opacity,scale] duration-150 ease-out data-focus-visible:outline-2", styles.thumb)} />
          </>
        )}
      </SliderTrack>
    </Slider>
  );
}

// The border between two panes, which is dragged, or moved with the arrow keys, to resize them.

export function PaneResizer(props: {
  label: string;
  /** The direction of the border: a vertical one is dragged sideways. */
  orientation: "vertical" | "horizontal";
  value: number;
  min: number;
  max: number;
  /** How much the value changes when the border moves by one pixel towards the end of the page. */
  perPixel: () => number;
  /** Called as the border moves, and with null when it is let go. */
  onChange: (value: number | null) => void;
  /** Called with the value that the border is let go at. */
  onCommit: (value: number) => void;
  /** Called when the border is double-clicked, which puts it back where it is by default. */
  onReset: () => void;
  className?: string;
}) {
  const { orientation, min, max } = props;
  const drag = useRef(props.value);
  const [moving, setMoving] = useState(false);
  const { focusProps, isFocusVisible } = useFocusRing();
  const { moveProps } = useMove({
    onMoveStart: () => {
      drag.current = props.value;
      setMoving(true);
    },
    onMove: (event) => {
      drag.current += (orientation === "vertical" ? event.deltaX : event.deltaY) * props.perPixel();
      props.onChange(Math.min(max, Math.max(min, drag.current)));
    },
    onMoveEnd: () => {
      setMoving(false);
      props.onCommit(Math.min(max, Math.max(min, drag.current)));
      props.onChange(null);
    },
  });
  return (
    <div
      {...moveProps}
      {...focusProps}
      role="separator"
      tabIndex={0}
      aria-label={props.label}
      aria-orientation={orientation}
      aria-valuenow={props.value}
      aria-valuemin={min}
      aria-valuemax={max}
      onDoubleClick={props.onReset}
      className={cx(
        // The line is a hairline, and what is grabbed is wider than it. It lights up once the
        // pointer rests on it, not as the pointer crosses it.
        "relative z-4 shrink-0 touch-none outline-0 transition-colors duration-150 after:absolute hover:bg-white/50 hover:delay-150",
        orientation === "vertical" ? "w-px cursor-col-resize after:inset-y-0 after:-inset-x-1.25" : "h-px cursor-row-resize after:inset-x-0 after:-inset-y-1.25",
        moving || isFocusVisible ? "bg-white/50" : "bg-line",
        props.className,
      )}
    />
  );
}

// What the interface shows from outside of React: the menu of a row, a question in a dialog.

class Signal<T> {
  private value: T | null = null;
  private listeners = new Set<() => void>();

  get = (): T | null => this.value;

  set(value: T | null): void {
    this.value = value;
    for (const listener of [...this.listeners]) listener();
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };
}

function useSignal<T>(signal: Signal<T>): T | null {
  return useSyncExternalStore(signal.subscribe, signal.get);
}

// Menus: the actions on a row, opened where it was clicked.

export interface MenuAction {
  label: string;
  action: () => void;
  disabled?: boolean | undefined;
  /** What shows at the end of the item: a value. */
  hint?: string;
  /** Whether the item is one of a set that is on, which shows a check at its end. */
  checked?: boolean;
}

export type MenuEntry = MenuAction | { section: string; actions: MenuAction[] } | "separator";

interface OpenMenu {
  x: number;
  y: number;
  /** Whether the menu ends at `x`, rather than starts at it. */
  end?: boolean;
  entries: MenuEntry[];
}

const openedMenu = new Signal<OpenMenu>();

/** Open a menu where the pointer is, in place of the menu of the browser. */
export function openMenu(event: { clientX: number; clientY: number; preventDefault(): void }, entries: MenuEntry[]): void {
  event.preventDefault();
  openedMenu.set({ x: event.clientX, y: event.clientY, entries });
}

/** Open a menu below an element, as the menu of a button. */
export function openMenuBelow(element: Element, entries: MenuEntry[]): void {
  const box = element.getBoundingClientRect();
  // The menu of a button at the end of the window opens inwards, from the end of the button.
  const end = box.right > (innerWidth * 2) / 3;
  openedMenu.set({ x: end ? box.right : box.left, y: box.bottom + 4, end, entries });
}

function MenuAction({ entry }: { entry: MenuAction }) {
  return (
    <MenuItem
      isDisabled={entry.disabled ?? false}
      onAction={entry.action}
      textValue={entry.label}
      className="flex cursor-default justify-between gap-4.5 rounded-[7px] px-2.5 py-0.75 text-soft outline-0 data-disabled:text-faint data-focus-visible:bg-selected data-hovered:bg-selected data-hovered:text-white data-pressed:bg-selected phone:px-3.5 phone:py-2.5 phone:text-white"
    >
      <span>{entry.label}</span>
      {entry.hint && <span className="text-dim tabular-nums">{entry.hint}</span>}
      {entry.checked && <Icon name="check" className="size-3 self-center text-soft" />}
    </MenuItem>
  );
}

/** Shows the menu that is open. The app renders one. */
export function MenuHost() {
  const opened = useSignal(openedMenu);
  // The menu keeps its items while it leaves.
  const last = useRef(opened);
  if (opened) last.current = opened;
  const menu = last.current;
  const anchor = useRef<HTMLDivElement>(null);
  const close = () => openedMenu.set(null);
  return (
    <>
      <div ref={anchor} className="pointer-events-none fixed size-0" style={{ left: menu?.x ?? 0, top: menu?.y ?? 0 }} />
      <Popover
        triggerRef={anchor}
        isOpen={opened !== null}
        onOpenChange={(open) => !open && close()}
        placement={menu?.end ? "bottom end" : "bottom start"}
        offset={0}
        className={cx(
          menu?.end ? "data-[placement=bottom]:origin-top-right data-[placement=top]:origin-bottom-right" : "data-[placement=bottom]:origin-top-left data-[placement=top]:origin-bottom-left",
          POPOVER_MOTION,
        )}
      >
        <Menu
          aria-label="Actions"
          autoFocus="first"
          onClose={close}
          className={cx("scrollbar-thin max-h-[70vh] min-w-50 overflow-auto rounded-xl p-1.25 phone:min-w-46 phone:rounded-2xl outline-0", POPOVER)}
        >
          {menu?.entries.map((entry, i) =>
            entry === "separator" ? (
              <Separator key={i} className="mx-1 my-1.25 border-t border-line" />
            ) : "section" in entry ? (
              <MenuSection key={i}>
                <Header className="px-2.5 py-0.75 text-2xs font-medium text-faint phone:px-3.5 phone:pt-1.5 phone:text-3xs">{entry.section}</Header>
                {entry.actions.map((action, j) => (
                  <MenuAction key={j} entry={action} />
                ))}
              </MenuSection>
            ) : (
              <MenuAction key={i} entry={entry} />
            ),
          )}
        </Menu>
      </Popover>
    </>
  );
}

// Dialogs: a question that the interface asks, answered by a promise.

interface QuestionText {
  title: string;
  text?: string;
  /** The label of the button that answers. */
  confirm: string;
}

type Question =
  | (QuestionText & { kind: "confirm"; resolve: (confirmed: boolean) => void })
  | (QuestionText & { kind: "text"; value: string; resolve: (answer: string | null) => void })
  | (QuestionText & { kind: "number"; value: number | null; min: number; max: number; resolve: (answer: NumberAnswer | null) => void });

/** A number, or null when the field was left empty. */
export interface NumberAnswer {
  value: number | null;
}

const openedQuestion = new Signal<Question>();

/** Ask to confirm something. Resolves to whether it was confirmed. */
export function confirm(question: QuestionText): Promise<boolean> {
  return new Promise((resolve) => openedQuestion.set({ ...question, kind: "confirm", resolve }));
}

/** Ask for a line of text. Resolves to null when the dialog is dismissed. */
export function askText(question: QuestionText & { value: string }): Promise<string | null> {
  return new Promise((resolve) => openedQuestion.set({ ...question, kind: "text", resolve }));
}

/** Ask for a number in a range. Resolves to null when the dialog is dismissed. */
export function askNumber(question: QuestionText & { value: number | null; min: number; max: number }): Promise<NumberAnswer | null> {
  return new Promise((resolve) => openedQuestion.set({ ...question, kind: "number", resolve }));
}

const DIALOG_INPUT = "mb-3 h-6.5 w-full rounded-full border border-outline bg-transparent px-2.5 outline-0 transition-colors duration-150 select-text focus:border-white focus:bg-white/5 phone:h-9 phone:px-3.5 supports-[-webkit-touch-callout:none]:phone:text-lg";

function QuestionForm({ question }: { question: Question }) {
  const [text, setText] = useState(question.kind === "text" ? question.value : "");
  const [number, setNumber] = useState(question.kind === "number" ? (question.value ?? NaN) : NaN);
  // A number out of the range is said to be, rather than changed to the nearest one that is in it.
  const outOfRange = question.kind === "number" && (number < question.min || number > question.max);
  const close = () => openedQuestion.set(null);
  const dismiss = () => {
    if (question.kind === "confirm") question.resolve(false);
    else question.resolve(null);
    close();
  };
  const answer = () => {
    if (outOfRange) return;
    if (question.kind === "confirm") question.resolve(true);
    else if (question.kind === "text") question.resolve(text);
    else question.resolve({ value: Number.isNaN(number) ? null : number });
    close();
  };
  return (
    <ModalOverlay
      isOpen
      isDismissable
      onOpenChange={(open) => !open && dismiss()}
      className="fixed inset-0 z-40 grid place-items-center bg-black/60 p-3 data-entering:animate-fade data-exiting:animate-fade-out"
    >
      <Modal className="w-full max-w-90 data-entering:animate-rise phone:max-w-72">
        <Dialog className={cx("rounded-2xl p-4 outline-0", POPOVER)}>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              answer();
            }}
          >
            <Heading slot="title" className="mb-1 text-md font-semibold phone:text-xs">
              {question.title}
            </Heading>
            {question.text && <p className="mb-3 text-dim phone:text-3xs">{question.text}</p>}
            {question.kind === "text" && (
              <TextField aria-label={question.title} autoFocus value={text} onChange={setText}>
                <Input className={DIALOG_INPUT} />
              </TextField>
            )}
            {question.kind === "number" && (
              <NumberField aria-label={question.title} autoFocus value={number} onChange={setNumber} step={1} isInvalid={outOfRange}>
                <Input className={cx(DIALOG_INPUT, "data-invalid:border-failed")} />
                {outOfRange && (
                  <Text slot="errorMessage" className="-mt-1.5 mb-3 block text-2xs text-failed phone:text-3xs">
                    Enter a number from {question.min} to {question.max}.
                  </Text>
                )}
              </NumberField>
            )}
            <div className="flex justify-end gap-1.5">
              <Button size="md" onPress={dismiss}>
                Cancel
              </Button>
              <Button size="md" tone="solid" type="submit" autoFocus={question.kind === "confirm"}>
                {question.confirm}
              </Button>
            </div>
          </form>
        </Dialog>
      </Modal>
    </ModalOverlay>
  );
}

/** Shows the question that is asked. The app renders one. */
export function QuestionHost() {
  const question = useSignal(openedQuestion);
  // A question starts from its own value, not from what was typed into the one before it.
  return question && <QuestionForm key={question.title} question={question} />;
}
