export const readingSizes = [
    { value: "compact", label: "紧凑", size: 12 },
    { value: "standard", label: "标准", size: 15 },
    { value: "comfortable", label: "舒适", size: 16 },
] as const;

export function readingSize(value: string) {
    return readingSizes.find(item => item.value === value)?.size ?? readingSizes[1].size;
}

// The workspace excludes the navigation rail. Preserve at least 500px for the conversation.
export function inspectorLayout(available: number, preferred: number, wide: boolean) {
    const overlay = available < 864;
    const min = 340;
    const max = Math.max(min, Math.floor(available) - 506);
    const standard = Math.round(Math.min(500, Math.max(360, available * 0.368)));
    const normal = Number.isFinite(preferred) && preferred >= min ? preferred : standard;
    const target = wide ? Math.max(580, normal) : normal;
    return { overlay, min, max, width: Math.min(max, Math.round(target)) };
}

export const navigationDefault = 268;
export const navigationMin = 220;
export function navigationLayout(viewport: number, preferred: number) {
    const max = Math.max(navigationMin, Math.min(440, Math.floor(viewport * 0.4)));
    const width = Number.isFinite(preferred) ? Math.round(preferred) : navigationDefault;
    return { width: Math.min(max, Math.max(navigationMin, width)), max };
}
