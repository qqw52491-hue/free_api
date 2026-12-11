import type { AgentStepItem, AgentToolStatus } from "./types";

export type DeliveryScope = "main" | "child" | "review";
type DeliveryStep = Pick<AgentStepItem, "tool" | "action" | "status" | "deliveryCommitted">;

export function isFinishStep(step: { tool?: string; action?: string }): boolean {
    return step.tool?.toLowerCase() === "finish" || step.action?.toLowerCase() === "finish";
}

export function isDeliveryCheckStep(step: { tool?: string; action?: string }): boolean {
    return isFinishStep(step) || step.tool?.toLowerCase() === "prepare_finish"
        || step.action?.toLowerCase() === "prepare_finish";
}

export function deliveryLabel(step: {
    tool?: string;
    action?: string;
    status: AgentToolStatus;
    deliveryCommitted?: boolean;
}, scope: DeliveryScope = "main"): string | undefined {
    if (!isFinishStep(step)) {
        return step.tool === "prepare_finish" || step.action === "prepare_finish" ? "交付预检" : undefined;
    }
    if (scope === "review") {
        if (step.status === "challenged" || step.status === "failed") return "审查结果未提交";
        return step.status === "succeeded" ? "审查结果" : "提交审查结果";
    }
    if (scope === "child") {
        if (step.status === "challenged") return "交接被拦";
        if (step.status === "failed") return "交接失败";
        return step.status === "succeeded" ? "子任务交接" : "提交子任务结果";
    }
    if (step.status === "challenged") return "交付被拦";
    if (step.status === "failed") return "交付失败";
    return step.status === "succeeded" && step.deliveryCommitted ? "终态交付" : "提交交付";
}

export function markCommittedDelivery(step?: DeliveryStep): void {
    if (step?.status === "succeeded" && isFinishStep(step)) step.deliveryCommitted = true;
}
