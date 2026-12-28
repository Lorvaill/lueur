// Corsair Sabre RGB. Écrit pour Lueur.
//
// Pourquoi un pilote à part : le plugin SignalRGB n'allume pas ces souris. Leur firmware annonce un
// chargeur de version x.0, il prend ce zéro pour une réponse vide, n'identifie donc pas « souris »
// et envoie un mode d'éclairage sans type d'appareil. Il numérote aussi les zones à partir de 0
// alors qu'elles vont de 1 à 4.
//
// Ce firmware supporte mal d'être bousculé : on lui parle peu, jamais deux paquets sans pause.
export function Name() { return "Corsair Sabre RGB"; }
export function VendorId() { return 0x1b1c; }
export function ProductId() { return [0x1b14, 0x1b19, 0x1b2f, 0x1b32]; }
export function DeviceType() { return "mouse"; }
export function Size() { return [3, 3]; }
export function Validate(e) { return e.interface === 1 && e.usage_page === 0xffc2; }

const zones = [
	{ id: 1, name: "Dessous", at: [0, 1] },
	{ id: 2, name: "Logo", at: [1, 2] },
	{ id: 3, name: "Témoin DPI", at: [1, 1] },
	{ id: 4, name: "Molette", at: [1, 0] },
];
export function LedNames() { return zones.map((z) => z.name); }
export function LedPositions() { return zones.map((z) => z.at); }

const send = (...bytes) => device.write([0x00, 0x07, ...bytes], 65);
let last = "", sent = 0;

export function Initialize() {
	send(0x05, 0x02, 0x00, 0x01); // éclairage piloté par le PC (0x01 = souris) ; boutons et DPI inchangés
	device.pause(50);
	last = "";
}

export function Render() {
	const now = Date.now();
	if (now - sent < 50) return; // 20 envois par seconde au plus
	const data = zones.flatMap((z) => [z.id, ...device.color(...z.at)]);
	const key = data.join();
	if (key === last && now - sent < 2000) return;
	send(0x22, zones.length, 0x01, ...data);
	last = key; sent = now;
}

export function Shutdown() {
	device.pause(50);
	send(0x05, 0x01, 0x00, 0x01); // la souris reprend son propre éclairage
	device.pause(50);
}
