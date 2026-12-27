import { api } from "./api.js";

const RANK = { cashier: 0, manager: 1, owner: 2 };

export const MODULE_LABELS = {
  floor: "Floor service",
  printing: "Printing",
  aggregators: "Aggregators",
  dashboard: "Dashboard",
  staff: "Staff logins",
};

export const ROLE_LABELS = { owner: "Owner", manager: "Manager", cashier: "Cashier" };

export const access = {
  status: null,

  async load() {
    access.status = await api.accessStatus();
    return access.status;
  },

  has(module) {
    return Boolean(access.status?.license.modules.includes(module));
  },

  can(role) {
    const mine = access.status?.role;
    return mine != null && RANK[mine] >= RANK[role];
  },

  locked() {
    return Boolean(access.status?.login_required && !access.status.staff);
  },

  get phase() {
    return access.status?.license.phase ?? "open";
  },

  /** Menu, settings and other management screens. */
  manages() {
    return access.can("manager") && access.phase !== "grace";
  },
};
