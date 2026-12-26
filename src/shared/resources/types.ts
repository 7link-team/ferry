/**
 * The configuration contract for the two shared components. This file is the
 * authority on what a resource page can express; `ResourceTable` and
 * `ResourceForm` are its only consumers.
 *
 * Extending a resource's needs means adding a field here, never forking a
 * component (CLAUDE.md §12).
 */
import type { ReactNode } from "react";
import type { Envelope } from "../api/resource";
import type { Route } from "../routing/types";

export interface Option {
  /** Optional rich label, preserving plain label text for search/accessibility. */
  content?: ReactNode;
  value: string;
  label: string;
  /** Display-only translations; never used as submitted machine values. */
  labels?: Record<string, string>;
  /** Optional validated dictionary presentation color; values remain stable. */
  color?: string;
  /** Explicit message key; raw labels remain stable action/configuration identities. */
  labelKey?: string | undefined;
  group?: string;
  groupKey?: string;
  requires?: string[];
  disabled?: boolean;
}
export type Options = Option[] | (() => Promise<Option[]>);

export interface Filter {
  key: string;
  label: string;
  /** Explicit message key; raw labels remain stable action/configuration identities. */
  labelKey?: string | undefined;
  type: "text" | "select" | "date" | "number";
  options?: Options;
  placeholder?: string;
  placeholderKey?: string;
}

export interface Column<T> {
  key: string;
  label: string;
  /** Explicit message key; raw labels remain stable action/configuration identities. */
  labelKey?: string | undefined;
  /** Fixed px width. Leave one column unset so it absorbs the spare space. */
  width?: number;
  align?: "left" | "right";
  sortable?: boolean;
  render?: (row: T) => ReactNode;
}

export interface RowAction<T> {
  /** One of the four standard actions: fixes its icon and its place in the row. */
  kind?: "view" | "edit" | "clone" | "delete";
  label: string;
  /** Explicit message key; raw labels remain stable action/configuration identities. */
  labelKey?: string | undefined;
  icon?: ReactNode;
  /** Actions of one slot share one place in the row: opposites such as pause and
   *  resume, of which `when` picks the one that applies. */
  slot?: string;
  newTab?: boolean;
  /** Without it the action is missing from the whole list, never from single rows. */
  permission?: string;
  /** Navigating action: becomes a real link. */
  to?: (row: T) => Partial<Route>;
  query?: (row: T) => Record<string, string>;
  /** A link outside the router, such as a file; `download` names the saved file. */
  href?: (row: T) => string;
  download?: (row: T) => string;
  /** Executing action: destructive ones confirm first. */
  action?: (row: T, values?: Record<string, unknown>) => Promise<void>;
  /** Shared action form, for operations needing explicit input before execution. */
  parameters?: (row: T) => FormField<Record<string, unknown>>[];
  initialValues?: (row: T) => Record<string, unknown>;
  dialogWidth?: "wide";
  description?: string;
  descriptionKey?: string;
  destructive?: boolean;
  /** Whether the action applies to the row. In a list it stays in its place, greyed out; elsewhere it is left out. */
  when?: (row: T) => boolean;
  disabled?: (row: T) => boolean;
  /** Why `when` or `disabled` rules the action out; a general reason is shown without it. */
  disabledReason?: (row: T) => string;
}

export interface BulkAction {
  label: string;
  /** Explicit message key; raw labels remain stable action/configuration identities. */
  labelKey?: string | undefined;
  permission?: string;
  destructive?: boolean;
  action: (ids: string[]) => Promise<void>;
}

export interface ListConfig<T> {
  /** Isolate URL state when several lists share a detail page. */
  queryPrefix?: string;
  filterPresets?: { label: string; labelKey?: string | undefined; presets: { label: string; labelKey?: string | undefined; values: Record<string, string> | (() => Record<string, string>) }[] }[];
  /** A report summary shares the table's committed filters, loading and refresh. */
  summary?: (data: Envelope<T>) => ReactNode;
  footerSummary?: (data: Envelope<T>) => ReactNode;
  permissionResource?: string;
  /** REST resource name; the URL is /api/workspaces/{ws}/{resource}. */
  resource: string;
  /** Explicit API path for global resources (without /api). */
  endpoint?: string;
  /** Minimum data viewport height when the page owns additional scrolling content. */
  minDataHeight?: number | "row";
  defaultPageSize?: number;
  /** Remote providers expose a next page without a reliable total count. */
  pagination?: "next";
  defaultRefresh?: number;
  rowKey: (row: T) => string;
  /** Open a read-only detail view without navigating to a resource form. */
  onRowClick?: (row: T) => void;
  /** Optional namespace directory browser. An empty key places a row at the root. */
  grouping?: { label: string; labelKey?: string | undefined; key: (row: T) => string };
  filters?: Filter[];
  columns: Column<T>[];
  actions?: RowAction<T>[];
  bulk?: BulkAction[];
  toolbar?: {
    content?: { permission?: string; render: (reload: () => void) => ReactNode };
    create?: boolean | { label: string; labelKey?: string | undefined };
    import?: boolean;
    export?: boolean;
  };
  /** Conditions applied on every request but not shown as filters — this is
   *  how one resource serves several menu entries (cron-jobs scope, …). */
  fixed?: Record<string, string>;
  empty?: string;
  emptyKey?: string;
}

export type FieldType =
  | "connection-repositories"
  | "author-aliases"
  | "repository-source"
  | "marketplace-repository"
  | "actions-editor"
  | "actions-template-editor"
  | "cron"
  | "text"
  | "textarea"
  | "number"
  | "select"
  | "switch"
  | "password"
  | "secret"
  | "code"
  | "manifest"
  | "multiselect"
  | "custom"
  /** Read-only list of records (e.g. commits) described by `record`. */
  | "records";

export interface FormField<T> {
  key: string;
  label: string;
  /** Explicit message key; raw labels remain stable action/configuration identities. */
  labelKey?: string | undefined;
  type: FieldType;
  required?: boolean | ((draft: Partial<T>) => boolean);
  /** Inclusive lower bound for a numeric input. */
  min?: number;
  max?: number;
  disabled?: (draft: Partial<T>) => boolean;
  render?: (props: { workspace: string; draft: Partial<T>; readOnly: boolean; onPatch: (patch: Partial<T>) => void; onValidityChange: (blocked: boolean) => void }) => ReactNode;
  createOption?: { label: string; labelKey?: string | undefined; permission: string; fields: FormField<Record<string, unknown>>[]; create: (values: Record<string, unknown>) => Promise<Option> };
  help?: string;
  helpKey?: string;
  placeholder?: string;
  placeholderKey?: string;
  options?: Options;
  /** Show a search input above multiselect choices. */
  searchable?: boolean;
  /** Filter loaded choices against the current record, e.g. exclude itself. */
  optionFilter?: (option: Option, draft: Partial<T>) => boolean;
  /** Legacy values meaning no selection for this field; never applied to numeric metrics. */
  emptyValues?: readonly (string | number)[];
  emptyLabel?: string;
  emptyLabelKey?: string;
  when?: (draft: Partial<T>) => boolean;
  /** Settable on create, fixed afterwards. */
  immutable?: boolean;
  /** Clear dependent selections when this field changes. */
  resetOnChange?: string[];
  /** Derive dependent values atomically after resetting this field's dependents. */
  patchOnChange?: (value: unknown, draft: Partial<T>) => Partial<T>;
  /** Context label for the shared plain-Git repository add control. */
  repositoryAddLabelKey?: string;
  /** Metadata key for a stored secret's presence (never its value). */
  stored?: string;
  /** Suppress optional write-only value status copy in compact configuration forms. */
  hideSecretStatus?: boolean;
  /** Explicitly opt into replacing an existing write-only value, including with empty text. */
  replaceOnEdit?: boolean;
  /** Optional audited plaintext action, only offered on the detail page. */
  reveal?: { permission: string; action: (row: Partial<T>) => Promise<string> };
  /** 2 makes the field span the whole two-column grid. */
  span?: 1 | 2;
  /** Static selects size to their labels; use full for long directory/name pickers. */
  width?: "auto" | "full";
  /** Read-only text shown instead of the raw value, e.g. a formatted time. */
  display?: (row: Partial<T>) => ReactNode;
  /** Render an http(s) value as an external link on detail pages. */
  link?: boolean;
  /** Copy a public field value beside its control or detail text. */
  copyable?: boolean;
  /** How each item of a `records` field is shown. */
  record?: {
    title: (item: Record<string, unknown>) => string;
    meta?: (item: Record<string, unknown>) => ReactNode;
    body?: (item: Record<string, unknown>) => ReactNode;
    href?: (item: Record<string, unknown>) => string;
  };
}

export interface FormConfig<T> {
  /** Render grouped sections together with a scroll-linked table of contents. */
  sectionNavigation?: "scroll";
  /** Same section surface for application catalog, authoring and instances. */
  sectionAppearance?: "configuration";
  /** A resource-specific editor inside the shared full-height form workspace. */
  editor?: { field: string; nameLabel: string };
  width?: "full";
  /** Numbered, framed sections for forms with distinct setup responsibilities. */
  presentation?: "sections";
  description?: string;
  descriptionKey?: string;
  /** Explanation beside a disabled submit button when a custom field is incomplete. */
  incompleteMessage?: string;
  incompleteMessageKey?: string;
  permissionResource?: string;
  resource: string;
  /** Explicit API path for global resources (without /api). */
  endpoint?: string;
  /** `group` places a section under a side menu entry of that name; sections of
   *  one group that set `tab` are shown as tabs. One save covers every group. */
  sections: { title?: string; titleKey?: string; description?: string; descriptionKey?: string; fullWidth?: boolean; group?: string; groupKey?: string; tab?: string; tabKey?: string; fields: FormField<T>[] }[];
  /** Heading for the detail and edit pages. */
  heading: (row: T) => string;
  /** Values a create form starts from. */
  blank: Partial<T>;
  /** Create-form fields a caller may preset through the URL query; a preset value is locked. */
  queryDefaults?: string[];
  readOnly?: (row: Partial<T>) => boolean;
  /** Full replacement for the values a clone starts from (see `cloneDraft`). */
  copy?: (row: T) => Partial<T>;
  /** Every creatable form can be cloned. `false` where a record is meaningful only once;
   *  `when` limits it per row, `values` overrides copied values (e.g. start disabled). */
  clone?: false | {
    when?: (row: T) => boolean;
    /** Why `when` rules a record out. */
    reason?: () => string;
    values?: (row: T) => Partial<T>;
    /** Whether the record holds a secret its `has_*` flags do not show. */
    secrets?: (row: T) => boolean;
  };
  /** Normalize persisted values for the edit form, retaining the row version. */
  editValues?: (row: T) => Partial<T>;
  viewActions?: (RowAction<T> & { section?: string; iconOnly?: boolean })[];
  /** A second submit button: save, then run this on the saved record (e.g. "save and test"). */
  saveAndAct?: { label: string; labelKey?: string; permission?: string; when?: (draft: Partial<T>) => boolean; run: (row: T) => Promise<void> };
  pollMs?: (row: Partial<T>) => number;
  generator?: {
    list: (query: { page: number; pageSize: number; search: string; signal: AbortSignal }) => Promise<Envelope<{ id: string; name: string; description?: string; version: number }>>;
    load: (id: string) => Promise<{ name: string; version: number; fields: FormField<Record<string, unknown>>[]; values: Record<string, unknown> }>;
    generate: (id: string, version: number, values: Record<string, unknown>) => Promise<Partial<T>>;
  };
}
