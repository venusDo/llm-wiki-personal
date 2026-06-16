import { listDirectory, readFile, writeFile } from "@/commands/fs"
import type { ReviewItem } from "@/stores/review-store"
import { normalizePath } from "@/lib/path-utils"
import { makeQueryFileName } from "@/lib/wiki-filename"

export interface CreatedReviewPage {
  date: string
  dir: "queries" | "entities" | "concepts"
  fileName: string
  filePath: string
  pageContent: string
  pageType: "query" | "entity" | "concept"
}

export function actionLooksLikeResearch(action: string): boolean {
  if (action.startsWith("__")) return false
  const lower = action.toLowerCase()
  return (
    lower.includes("research") ||
    lower.includes("investigate") ||
    lower.includes("explore") ||
    lower.includes("look into") ||
    lower.includes("研究") ||
    lower.includes("调研") ||
    lower.includes("探索")
  )
}

export function actionLooksLikeOpen(action: string): boolean {
  const lower = action.trim().toLowerCase()
  return (
    lower === "open" ||
    lower === "view" ||
    lower === "open page" ||
    lower === "view page" ||
    lower === "打开" ||
    lower === "查看" ||
    lower === "打开页面" ||
    lower === "查看页面"
  )
}

export function actionIsDismissal(action: string): boolean {
  const lower = action.toLowerCase()
  return (
    lower === "skip" ||
    lower === "dismiss" ||
    lower === "ignore" ||
    lower === "跳过" ||
    lower === "忽略" ||
    lower === "approve" ||
    lower === "keep existing" ||
    lower === "no"
  )
}

export function actionLooksLikeCreate(action: string): boolean {
  return !actionIsDismissal(action)
}

export function detectPageType(
  action: string,
  reviewType: ReviewItem["type"],
): "query" | "entity" | "concept" {
  const lower = action.toLowerCase()
  if (lower.includes("entity") || lower.includes("实体")) return "entity"
  if (lower.includes("concept") || lower.includes("概念")) return "concept"
  if (lower.includes("comparison") || lower.includes("compare") || lower.includes("比较")) return "query"
  if (lower.includes("synthesis") || lower.includes("综合")) return "query"
  if (reviewType === "missing-page") return "concept"
  if (reviewType === "suggestion") return "query"
  return "query"
}

function sectionHeaderFor(dir: CreatedReviewPage["dir"]): string {
  return `## ${dir.charAt(0).toUpperCase() + dir.slice(1)}`
}

export async function createPageFromReviewItem(
  projectPath: string,
  item: Pick<ReviewItem, "title" | "description" | "type">,
  action: string,
): Promise<CreatedReviewPage> {
  const pp = normalizePath(projectPath)
  const title = item.title.replace(/^(Create|Save|Add)[:\s]*/i, "").trim() || "Untitled"
  const { date, fileName } = makeQueryFileName(title)
  const pageType = detectPageType(action, item.type)
  const dir: CreatedReviewPage["dir"] =
    pageType === "entity" ? "entities" : pageType === "concept" ? "concepts" : "queries"
  const filePath = `${pp}/wiki/${dir}/${fileName}`

  const pageContent = [
    "---",
    `type: ${pageType}`,
    `title: "${title.replace(/"/g, '\\"')}"`,
    `created: ${date}`,
    "tags: []",
    "related: []",
    "---",
    "",
    `# ${title}`,
    "",
    item.description,
    "",
  ].join("\n")
  await writeFile(filePath, pageContent)

  const indexPath = `${pp}/wiki/index.md`
  let indexContent = ""
  try {
    indexContent = await readFile(indexPath)
  } catch {
    indexContent = "# Wiki Index\n"
  }
  const sectionHeader = sectionHeaderFor(dir)
  const linkTarget = fileName.replace(/\.md$/, "")
  const entry = `- [[${dir}/${linkTarget}|${title}]]`
  if (indexContent.includes(sectionHeader)) {
    indexContent = indexContent.replace(
      new RegExp(`(${sectionHeader}\n)`),
      (match) => `${match}${entry}\n`,
    )
  } else {
    indexContent = `${indexContent.trimEnd()}\n\n${sectionHeader}\n${entry}\n`
  }
  await writeFile(indexPath, indexContent)

  const logPath = `${pp}/wiki/log.md`
  let logContent = ""
  try {
    logContent = await readFile(logPath)
  } catch {
    logContent = "# Wiki Log\n"
  }
  await writeFile(
    logPath,
    `${logContent.trimEnd()}\n- ${date}: Created ${pageType} page \`${fileName}\` from review\n`,
  )

  return {
    date,
    dir,
    fileName,
    filePath,
    pageContent,
    pageType,
  }
}

export async function refreshWikiTree(projectPath: string) {
  return listDirectory(normalizePath(projectPath))
}
