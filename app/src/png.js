/// A picture as text, the way it is sent to the exporter.
export const png = (cv) => cv.toDataURL('image/png').split(',')[1]
