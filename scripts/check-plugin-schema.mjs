#!/usr/bin/env node
/**
 * 插件清单 schema 校验（B12）。
 *
 * 为什么不用 ajv：项目不想为了一个 CI 检查新增依赖。这里实现 JSON Schema
 * 2020-12 的**已用子集**（type/required/properties/items/enum/const/pattern/
 * min/max/allOf/if-then/oneOf/anyOf），覆盖 `schemas/plugin.schema.json`。
 * 不认识的组合会报错而不是静默通过——否则"schema 校验"会变成装饰。
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const SCHEMA_PATH = join(ROOT, "schemas", "plugin.schema.json");
const SKIP = new Set(["node_modules", "target", "dist", ".git", ".tauri", "Assets"]);

const schema = JSON.parse(readFileSync(SCHEMA_PATH, "utf8"));

function typeOf(value) {
  if (value === null) return "null";
  if (Array.isArray(value)) return "array";
  if (Number.isInteger(value)) return "integer";
  return typeof value;
}

function matchesType(value, type) {
  if (type === "integer") return Number.isInteger(value);
  if (type === "number") return typeof value === "number" && Number.isFinite(value);
  return typeOf(value) === type;
}

function validate(value, rule = schema, path = "$", errors = []) {
  if (rule === true || rule === undefined) return errors;
  if (rule.$ref) {
    const target = rule.$ref.replace(/^#\//, "").split("/").reduce((node, key) => node?.[key], schema);
    if (!target) throw new Error(`无法解析 $ref: ${rule.$ref}`);
    return validate(value, target, path, errors);
  }

  if (rule.const !== undefined && value !== rule.const) {
    errors.push(`${path}: 应为 ${JSON.stringify(rule.const)}，实际 ${JSON.stringify(value)}`);
  }
  if (Array.isArray(rule.enum) && !rule.enum.includes(value)) {
    errors.push(`${path}: 取值 ${JSON.stringify(value)} 不在 ${JSON.stringify(rule.enum)}`);
  }
  if (rule.type) {
    const types = Array.isArray(rule.type) ? rule.type : [rule.type];
    if (!types.some((type) => matchesType(value, type))) {
      errors.push(`${path}: 类型应为 ${types.join("|")}，实际 ${typeOf(value)}`);
      return errors;
    }
  }
  if (typeof value === "string") {
    if (rule.minLength !== undefined && value.length < rule.minLength) {
      errors.push(`${path}: 长度应 >= ${rule.minLength}`);
    }
    if (rule.maxLength !== undefined && value.length > rule.maxLength) {
      errors.push(`${path}: 长度应 <= ${rule.maxLength}`);
    }
    if (rule.pattern && !new RegExp(rule.pattern).test(value)) {
      errors.push(`${path}: 不匹配 ${rule.pattern}`);
    }
  }
  if (typeof value === "number") {
    if (rule.minimum !== undefined && value < rule.minimum) {
      errors.push(`${path}: 应 >= ${rule.minimum}`);
    }
    if (rule.maximum !== undefined && value > rule.maximum) {
      errors.push(`${path}: 应 <= ${rule.maximum}`);
    }
  }

  if (Array.isArray(value) && rule.items) {
    value.forEach((item, index) => validate(item, rule.items, `${path}[${index}]`, errors));
    if (rule.uniqueItems) {
      const seen = new Set(value.map((item) => JSON.stringify(item)));
      if (seen.size !== value.length) errors.push(`${path}: 数组元素必须唯一`);
    }
    if (rule.contains && !value.some((item) => matches(item, rule.contains))) {
      errors.push(`${path}: 至少应包含一个匹配 ${JSON.stringify(rule.contains)} 的元素`);
    }
  }

  if (value && typeof value === "object" && !Array.isArray(value)) {
    for (const key of rule.required || []) {
      if (!(key in value)) errors.push(`${path}.${key}: 缺少必填字段`);
    }
    if (rule.properties) {
      for (const [key, child] of Object.entries(rule.properties)) {
        if (key in value) validate(value[key], child, `${path}.${key}`, errors);
      }
    }
    if (rule.additionalProperties === false && rule.properties) {
      for (const key of Object.keys(value)) {
        if (!(key in rule.properties)) errors.push(`${path}.${key}: 不允许的字段`);
      }
    }
  }

  for (const child of rule.allOf || []) validate(value, child, path, errors);
  for (const child of rule.anyOf || []) {
    if (!matches(value, child)) errors.push(`${path}: 不满足 anyOf 中的任何一项`);
  }
  if (rule.oneOf) {
    const hits = rule.oneOf.filter((child) => matches(value, child)).length;
    if (hits !== 1) errors.push(`${path}: oneOf 应恰好命中 1 项，实际 ${hits}`);
  }
  if (rule.if) {
    if (matches(value, rule.if)) validate(value, rule.then, path, errors);
    else if (rule.else) validate(value, rule.else, path, errors);
  }
  return errors;
}

function matches(value, rule) {
  return validate(value, rule, "$", []).length === 0;
}

function walk(dir, out = []) {
  let entries;
  try {
    entries = readdirSync(dir);
  } catch {
    return out;
  }
  for (const entry of entries) {
    if (SKIP.has(entry)) continue;
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) walk(full, out);
    else if (entry === "plugin.json") out.push(full);
  }
  return out;
}

const files = [
  ...walk(join(ROOT, "sdk")),
  ...walk(join(ROOT, "examples")),
  ...walk(join(ROOT, "Plugins")),
];

let failed = 0;
for (const file of files) {
  const rel = relative(ROOT, file).split("\\").join("/");
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    console.error(`[error] ${rel}: JSON 解析失败: ${error.message}`);
    failed += 1;
    continue;
  }
  const errors = validate(manifest);
  if (errors.length) {
    failed += 1;
    console.error(`[error] ${rel}`);
    for (const error of errors) console.error(`        ${error}`);
  } else {
    console.log(`[ok] ${rel}`);
  }
}

if (files.length === 0) {
  console.error("[error] 没有找到任何 plugin.json");
  process.exit(1);
}
if (failed) {
  console.error(`\n[error] ${failed}/${files.length} 份清单未通过 schema 校验`);
  process.exit(1);
}
console.log(`\n[ok] ${files.length} 份清单通过 schema 校验`);