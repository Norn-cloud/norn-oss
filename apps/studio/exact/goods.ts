const kinds: readonly (readonly [string, readonly string[]])[] = [
  ["droplet", ["oil", "ghee", "vinegar", "water", "زيت", "سمن", "خل", "مياه"]],
  ["milk", ["milk", "yogurt", "cream", "cheese", "حليب", "لبن", "جبن", "جبنة"]],
  ["coffee", ["coffee", "tea", "قهوة", "شاي"]],
  ["bean", ["bean", "chickpea", "lentil", "pea", "فول", "حمص", "عدس", "فاصوليا"]],
  ["nut", ["nut", "almond", "sesame", "tahini", "لوز", "سمسم", "طحينة"]],
  ["wheat", ["flour", "wheat", "rice", "oat", "bread", "دقيق", "قمح", "أرز", "خبز"]],
]
const known = new Map(kinds.flatMap(([icon, words]) => words.map(word => [word, icon] as const)))

export function goodsIcon(name: string) {
  const words = name.normalize("NFC").toLowerCase().match(/[\p{L}\p{M}]+/gu) ?? []
  for (const word of words) {
    const icon = known.get(word) ?? known.get(word.replace(/s$/, "")) ?? known.get(word.replace(/^ال/, ""))
    if (icon) return icon
  }
  return "package"
}
