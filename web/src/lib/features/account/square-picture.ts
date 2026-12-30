const SIDE = 256;

/**
 * The middle of a picture as a square PNG of at most 256 by 256, or nothing if the browser cannot
 * open the file. Only pixels are drawn, so nothing else the file holds goes along, such as where
 * a photo was taken.
 */
export async function squarePicture(file: Blob): Promise<Blob | undefined> {
	let image: ImageBitmap;
	try {
		image = await createImageBitmap(file, { imageOrientation: 'from-image' });
	} catch {
		return undefined;
	}
	const cut = Math.min(image.width, image.height);
	const canvas = document.createElement('canvas');
	canvas.width = canvas.height = Math.min(cut, SIDE);
	const context = canvas.getContext('2d');
	if (context) {
		context.imageSmoothingQuality = 'high';
		const [left, top] = [(image.width - cut) / 2, (image.height - cut) / 2];
		context.drawImage(image, left, top, cut, cut, 0, 0, canvas.width, canvas.height);
	}
	image.close();
	if (!context) return undefined;
	return new Promise((done) => canvas.toBlob((png) => done(png ?? undefined), 'image/png'));
}
