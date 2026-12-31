package wrapper

import "time"

// SetShutOut makes the wrapper give up sooner.
func SetShutOut(patience time.Duration) { shutOut = patience }

// AddImage says that these folders are of the image, where they are mounted one by one.
func AddImage(folders []string) { always = append(always, folders...) }
