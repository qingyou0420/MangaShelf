import { useEffect, useId, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";

export interface SelectOption<T extends string> {
  value: T;
  label: string;
}

interface SelectProps<T extends string> {
  label: string;
  value: T;
  options: Array<SelectOption<T>>;
  onChange: (value: T) => void;
  className?: string;
}

export function Select<T extends string>({
  label,
  value,
  options,
  onChange,
  className,
}: SelectProps<T>) {
  const [open, setOpen] = useState(false);
  const selectedIndex = Math.max(
    0,
    options.findIndex((option) => option.value === value),
  );
  const [activeIndex, setActiveIndex] = useState(selectedIndex);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const listboxId = useId();
  const selected = options.find((option) => option.value === value);

  useEffect(() => {
    if (open) {
      setActiveIndex(selectedIndex);
    }
  }, [open, selectedIndex]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const targetOption = optionRefs.current[activeIndex];
    if (targetOption && typeof targetOption.scrollIntoView === "function") {
      targetOption.scrollIntoView({ block: "nearest" });
    }
  }, [open, activeIndex]);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onPointer(event: MouseEvent) {
      if (!rootRef.current?.contains(event.target as Node)) {
        setOpen(false);
      }
    }
    function onWindowKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        event.stopImmediatePropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    }
    window.addEventListener("mousedown", onPointer);
    window.addEventListener("keydown", onWindowKey, true);
    return () => {
      window.removeEventListener("mousedown", onPointer);
      window.removeEventListener("keydown", onWindowKey, true);
    };
  }, [open]);

  function commitIndex(index: number) {
    const option = options[index];
    if (!option) {
      return;
    }
    onChange(option.value);
    setOpen(false);
    triggerRef.current?.focus();
  }

  function handleKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    const count = options.length;
    if (count === 0) {
      return;
    }

    if (!open) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        event.stopPropagation();
        event.nativeEvent.stopPropagation();
        setActiveIndex(selectedIndex);
        setOpen(true);
      }
      return;
    }

    switch (event.key) {
      case "ArrowDown": {
        event.preventDefault();
        event.stopPropagation();
        event.nativeEvent.stopPropagation();
        setActiveIndex((prev) => (prev + 1) % count);
        break;
      }
      case "ArrowUp": {
        event.preventDefault();
        event.stopPropagation();
        event.nativeEvent.stopPropagation();
        setActiveIndex((prev) => (prev - 1 + count) % count);
        break;
      }
      case "Home": {
        event.preventDefault();
        event.stopPropagation();
        event.nativeEvent.stopPropagation();
        setActiveIndex(0);
        break;
      }
      case "End": {
        event.preventDefault();
        event.stopPropagation();
        event.nativeEvent.stopPropagation();
        setActiveIndex(count - 1);
        break;
      }
      case "Enter":
      case " ": {
        event.preventDefault();
        event.stopPropagation();
        event.nativeEvent.stopPropagation();
        commitIndex(activeIndex);
        break;
      }
      case "Escape": {
        event.preventDefault();
        event.stopPropagation();
        event.nativeEvent.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
        break;
      }
      case "Tab": {
        setOpen(false);
        break;
      }
      default:
        break;
    }
  }

  const activeOptionId =
    open && options[activeIndex] ? `${listboxId}-opt-${activeIndex}` : undefined;

  return (
    <div
      className={className ? `ui-select ${className}` : "ui-select"}
      ref={rootRef}
      onKeyDown={handleKeyDown}
    >
      <button
        ref={triggerRef}
        type="button"
        className="ui-select-trigger"
        role="combobox"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listboxId : undefined}
        aria-activedescendant={activeOptionId}
        onClick={() => {
          setOpen((current) => {
            if (!current) {
              setActiveIndex(selectedIndex);
            }
            return !current;
          });
        }}
      >
        {selected?.label ?? value}
      </button>
      {open && (
        <ul
          id={listboxId}
          className="ui-select-menu"
          role="listbox"
          aria-label={label}
        >
          {options.map((option, index) => {
            const isSelected = option.value === value;
            const isHighlighted = index === activeIndex;
            return (
              <li key={option.value} role="none">
                <button
                  ref={(el) => {
                    optionRefs.current[index] = el;
                  }}
                  id={`${listboxId}-opt-${index}`}
                  type="button"
                  role="option"
                  tabIndex={-1}
                  aria-selected={isSelected}
                  className={[
                    "ui-select-option",
                    isSelected ? "active" : "",
                    isHighlighted ? "highlighted" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                  onMouseEnter={() => setActiveIndex(index)}
                  onClick={() => commitIndex(index)}
                >
                  {option.label}
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
