import { parseConditionValues } from './rule-cond';

/** 与流量规则共用逐行解析。Core 按大小写精确匹配，只去掉完全相同的进程名。 */
export function parseProcessNames(value: string): string[] {
  return [...new Set(parseConditionValues('processName', value))];
}
