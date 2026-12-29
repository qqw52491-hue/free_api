<template>
    <svg aria-hidden="true" viewBox="0 0 64 64" class="dot-face" :class="{ listening: thinking }">
        <defs>
            <radialGradient :id="tone" cx=".34" cy=".19" r=".83">
                <stop stop-color="#fff"/>
                <stop offset=".52" stop-color="#f2f5ff"/>
                <stop offset=".84" stop-color="#e2e5fa"/>
                <stop offset="1" stop-color="#bcc0e0"/>
            </radialGradient>
        </defs>
        <g class="dot-body">
            <path :fill="'url(#'+tone+')'" d="M18 11C23 3 36 2 43 10C53 9 60 16 58 26C65 34 60 46 52 48C49 59 39 62 31 57C24 62 13 57 12 48C3 45 0 34 6 27C4 18 9 11 18 11Z"/>
            <g class="dot-eyes" fill="#191d36">
                <ellipse cx="25.5" cy="30" rx="2.85" ry="4.8"/>
                <ellipse cx="39" cy="30" rx="2.85" ry="4.8"/>
                <g fill="#fff" opacity=".83"><circle cx="25" cy="28" r=".85"/><circle cx="38.5" cy="28" r=".85"/></g>
            </g>
        </g>
    </svg>
</template>

<script setup lang="ts">
import { useId } from "vue";
defineProps<{ thinking: boolean }>();
const tone = "dot-face-" + useId();
</script>

<style scoped>
.dot-face { display: block; width: 100%; height: 100%; overflow: visible; }
.dot-body { transform-origin: 32px 54px; }
.dot-eyes { transform-origin: 32px 30px; }
@media (prefers-reduced-motion: no-preference) {
    .dot-eyes { animation: dot-blink 5.6s ease-in-out infinite; }
    .listening .dot-body { animation: dot-breathe 1.4s ease-in-out infinite; }
}
@keyframes dot-blink {
    0%, 73%, 78%, 100% { transform: scaleY(1); }
    75.5% { transform: scaleY(.09); }
}
@keyframes dot-breathe {
    0%, 100% { transform: translateY(0) scale(1.025, .975); }
    48% { transform: translateY(-2px) scale(.975, 1.025); }
}
</style>
